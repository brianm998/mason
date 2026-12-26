// SPDX-License-Identifier: GPL-3.0-or-later

import MonitorCore
import MonitorPhone
import MonitorUI
import SwiftUI
import UIKit
import UserNotifications

/// Receives the push token and notification taps, which UIKit delivers only to a delegate. The
/// app hands it what to call in `MasonIOSApp.init`.
final class AppDelegate: NSObject, UIApplicationDelegate, UNUserNotificationCenterDelegate {
    @MainActor static var push: PushRegistrar?
    @MainActor static var model: MonitorModel?

    func application(_ application: UIApplication, didFinishLaunchingWithOptions o: [UIApplication.LaunchOptionsKey: Any]? = nil) -> Bool {
        UNUserNotificationCenter.current().delegate = self
        return true
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken token: Data) {
        Task { @MainActor in await Self.push?.didRegister(deviceToken: token) }
    }

    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: Error) {
        Task { @MainActor in Self.push?.didFailToRegister(error) }
    }

    /// In the foreground: a banner only when the item is not already on screen.
    func userNotificationCenter(_ c: UNUserNotificationCenter, willPresent n: UNNotification) async -> UNNotificationPresentationOptions {
        await MainActor.run {
            guard let p = PushPayload(userInfo: n.request.content.userInfo), let m = Self.model else { return [.banner, .sound] }
            return p.showsBanner(whileShowing: m.page) ? [.banner, .sound] : []
        }
    }

    /// A tap opens the task's page, or Home.
    func userNotificationCenter(_ c: UNUserNotificationCenter, didReceive r: UNNotificationResponse) async {
        await MainActor.run {
            if let p = PushPayload(userInfo: r.notification.request.content.userInfo) { Self.model?.go(p.page) }
        }
    }
}

/// The iOS app, one universal build for iPhone and iPad. The Xcode project is generated from
/// `ios/project.yml` by XcodeGen (`make ios`); it is not committed.
@main
struct MasonIOSApp: App {
    @State private var model: MonitorModel
    @StateObject private var session: RemoteSession
    @StateObject private var pairing: PairingModel
    @StateObject private var nearby: NearbyList
    @StateObject private var push: PushRegistrar
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var delegate
    @Environment(\.scenePhase) private var phase

    init() {
        let model = MonitorModel(preferences: DefaultsPreferences(), defaultTextScale: PlatformFeatures.defaultTextScale(iPad: UIDevice.current.userInterfaceIdiom == .pad, width: Double(UIScreen.main.bounds.width)))
        model.copier = { UIPasteboard.general.string = $0 }
        model.onOpenURL = { url in UIApplication.shared.open(url) }
        let store = DefaultsPairedStore()
        let tokens = KeychainTokenStore()
        let source = BonjourServiceSource()
        source.start()
        let session = RemoteSession(model: model, store: store, tokens: tokens, source: source)
        let push = PushRegistrar(
            prefs: DefaultsPushPrefs(),
            transport: { session.paired.map { PinnedPushTransport(daemon: $0) } },
            fingerprint: { session.paired?.fingerprint },
            requestRegistration: {
                UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound, .badge]) { ok, _ in
                    Task { @MainActor in
                        if ok { UIApplication.shared.registerForRemoteNotifications() } else { AppDelegate.push?.permissionDenied() }
                    }
                }
            })
        session.push = push
        AppDelegate.push = push
        AppDelegate.model = model
        _push = StateObject(wrappedValue: push)
        _model = State(initialValue: model)
        _session = StateObject(wrappedValue: session)
        _pairing = StateObject(wrappedValue: PairingModel(session: session, store: store, tokens: tokens, deviceName: UIDevice.current.name))
        _nearby = StateObject(wrappedValue: NearbyList(source: source))
    }

    var body: some Scene {
        WindowGroup {
            Group {
                switch session.state {
                case .unpaired: PairingView(model: pairing, nearby: nearby)
                case .paired: AppRoot(model: model, session: session, pairing: pairing, push: push)
                }
            }
            .sheet(isPresented: Binding(get: { push.needsExplanation && session.state == .paired }, set: { _ in })) {
                PushExplainView { push.explanationAnswered(allow: $0) }.interactiveDismissDisabled()
            }
            .onChange(of: session.state, initial: true) { _, s in
                if s == .paired { push.launched() }
            }
            // A mason://pair link (the camera app, a message) opens the pairing screen filled in.
            .onOpenURL { url in
                if session.state == .unpaired { pairing.open(url: url) }
            }
            // Last, so that the sheets above get it too.
            .motionEnabled()
        }
        .onChange(of: phase, initial: true) { _, p in
            if p == .active { session.activate(); Task { await push.sendIfChanged() } } else if p == .background { session.deactivate() }
        }
    }
}

/// Picks the layout by device idiom and the scene's width (not the size class): the pad root
/// (the shared `RootView` until the iPad layout exists) on an iPad at least `padMinimumWidth`
/// wide, the phone's otherwise. Navigation lives in the model, so a switch keeps the page.
/// Settings is the sidebar's Settings row; a pill in the top bar shows the connection.
struct AppRoot: View {
    let model: MonitorModel
    let session: RemoteSession
    let pairing: PairingModel
    let push: PushRegistrar
    private let idiom: RootChoice.Idiom = UIDevice.current.userInterfaceIdiom == .pad ? .pad : .phone
    @State private var width = Double(UIScreen.main.bounds.width)

    var body: some View {
        Group {
            switch RootChoice.choose(idiom: idiom, width: width) {
            case .pad: PadRootView(model: model)
            case .phone: PhoneRootView(model: model)
            }
        }
        // Measured on a background that fills the proposal, not on the content (#2752).
        .background { Color.clear.onGeometryChange(for: Double.self) { Double($0.size.width) } action: { width = $0 } }
        .onChange(of: width, initial: true) { _, w in
            model.adoptDefaultTextScale(PlatformFeatures.defaultTextScale(iPad: idiom == .pad, width: w))
        }
        .environment(\.iosChrome, IOSChrome { m in
            AnyView(IOSSettingsScreen(model: m, record: session.paired.map(PairedRecord.init),
                                      version: Bundle.main.infoDictionary?["CFBundleVersion"] as? String ?? "",
                                      forget: { pairing.forget() }) {
                PushSettingsSection(push: push)
            })
        })
    }
}
