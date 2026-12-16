// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest
@testable import MonitorCore

/// The node views: this Mac's switch, and a coordinator's list of nodes, read from the daemon's JSON.
final class NodesModelTests: XCTestCase {
    func testASwitchOffNodeSaysNothingFromOtherMacsRunsHere() {
        let n = NodeSelf(json: #"""
        {"serving": true, "switch": {"on": false}, "why_not": "the owner turned remote work off",
         "jobs": {"running": 0, "max": 2}, "coordinators": [{"name": "imac"}]}
        """#)
        XCTAssertTrue(n.serving)
        XCTAssertFalse(n.switchOn)
        XCTAssertEqual(n.coordinators, ["imac"])
        XCTAssertEqual(n.status, "Off: nothing from other Macs runs here.")
    }

    func testJobsThatAreStillRunningFinishWhenTheSwitchIsOff() {
        let n = NodeSelf(json: #"{"serving": true, "switch": {"on": false}, "jobs": {"running": 2, "max": 4}}"#)
        XCTAssertEqual(n.status, "Off. 2 jobs still running here will finish.")
        let one = NodeSelf(json: #"{"serving": true, "switch": {"on": false}, "jobs": {"running": 1, "max": 4}}"#)
        XCTAssertEqual(one.status, "Off. 1 job still running here will finish.")
    }

    func testAnOnNodeSaysWhyItTakesNothingWhenItDoesNot() {
        let hot = NodeSelf(json: #"{"serving": true, "switch": {"on": true}, "why_not": "too hot: die 96 °C", "jobs": {"running": 0, "max": 2}}"#)
        XCTAssertEqual(hot.status, "On, but not taking work now: too hot: die 96 °C.")
        let ok = NodeSelf(json: #"{"serving": true, "switch": {"on": true}, "jobs": {"running": 1, "max": 3}}"#)
        XCTAssertEqual(ok.status, "On. 1 of 3 jobs running.")
        let idle = NodeSelf(json: #"{"serving": true, "switch": {"on": true}, "jobs": {"running": 0, "max": 3}}"#)
        XCTAssertEqual(idle.status, "On: taking work from other Macs.")
    }

    func testAMacThatDoesNotServeHasNoSwitch() {
        XCTAssertFalse(NodeSelf(json: #"{"serving": false, "switch": {"on": false}}"#).serving)
        XCTAssertFalse(NodeSelf(json: "not json").serving)
        XCTAssertFalse(NodeSelf().serving)
    }

    func testTheCoordinatorsListShowsEachNodeAndHowManyTakeWork() throws {
        let s = NodesSnapshot(json: #"""
        {"enabled": true, "prefer": "nodes", "nodes": [
          {"name": "studio", "nid": "n1", "paired": true, "usable": true, "state": "accepting",
           "cpu_pct": 23, "thermal": {"die_c": 61.4}, "jobs": {"running": 1, "max": 4}},
          {"name": "mini", "nid": "n2", "paired": true, "usable": false,
           "state": "not accepting (the owner turned remote work off)"},
          {"name": "found", "nid": "n3", "paired": false, "usable": false, "state": "found over mDNS, not paired"}
        ]}
        """#)
        XCTAssertTrue(s.enabled)
        XCTAssertTrue(s.worthShowing)
        XCTAssertEqual(s.nodes.count, 3)
        XCTAssertEqual(s.header, "1 of 2 nodes taking work")
        let studio = try XCTUnwrap(s.nodes.first)
        XCTAssertEqual(studio.load, "CPU 23%, 61 °C, 1 of 4 jobs")
        XCTAssertEqual(s.nodes[1].load, "")
        XCTAssertEqual(studio.id, "n1")
    }

    func testTheSectionHidesUntilThereIsANodeOrNodesAreOn() {
        XCTAssertFalse(NodesSnapshot(json: #"{"enabled": false, "nodes": []}"#).worthShowing)
        XCTAssertTrue(NodesSnapshot(json: #"{"enabled": true, "nodes": []}"#).worthShowing)
        XCTAssertEqual(NodesSnapshot(json: #"{"enabled": true, "nodes": []}"#).header, "No node is paired.")
        XCTAssertEqual(NodesSnapshot(json: #"{"enabled": false, "nodes": [{"name": "x", "paired": true}]}"#).header,
                       "0 of 1 node taking work (nodes are off)")
    }

    func testEachNodesUpdateIsShownAndOnlyAStuckOneOffersUpdateNow() throws {
        let s = NodesSnapshot(json: #"""
        {"enabled": true, "prefer": "nodes", "nodes": [
          {"name": "marmot", "nid": "n1", "paired": true, "usable": true, "state": "accepting",
           "update": "building for arm64", "update_state": "building"},
          {"name": "mini", "nid": "n2", "paired": true, "usable": false, "state": "lost (6 polls without an answer)",
           "update": "will update when it returns", "update_state": "pending"},
          {"name": "studio", "nid": "n3", "paired": true, "usable": true, "state": "accepting",
           "update": "up to date", "update_state": "up-to-date"},
          {"name": "air", "nid": "n4", "paired": true, "usable": true, "state": "accepting",
           "update": "failed (the node said no)", "update_state": "failed"}
        ]}
        """#)
        XCTAssertEqual(s.nodes.map(\.canUpdateNow), [false, true, false, true])
        XCTAssertEqual(s.nodes[0].update, "building for arm64")
        XCTAssertEqual(
            s.updateSummary,
            "marmot: building for arm64; mini: will update when it returns; air: failed (the node said no)"
        )
    }

    func testTheUpdateSummaryIsQuietWhenEveryNodeIsUpToDateOrTheDaemonSaysNothing() {
        let done = NodesSnapshot(json: #"""
        {"enabled": true, "nodes": [
          {"name": "a", "paired": true, "update": "up to date", "update_state": "up-to-date"},
          {"name": "b", "paired": true, "update": "up to date", "update_state": "up-to-date"}]}
        """#)
        XCTAssertEqual(done.updateSummary, "2 nodes up to date")
        let one = NodesSnapshot(json: #"{"nodes": [{"name": "a", "paired": true, "update": "up to date", "update_state": "up-to-date"}]}"#)
        XCTAssertEqual(one.updateSummary, "1 node up to date")
        // An older daemon sends no update, an unpaired node has none.
        let old = NodesSnapshot(json: #"{"nodes": [{"name": "a", "paired": true}, {"name": "b", "paired": false}]}"#)
        XCTAssertNil(old.updateSummary)
        XCTAssertFalse(old.nodes[0].canUpdateNow)
    }

    // MARK: the job limit (#1353)

    @MainActor
    private func jobsModel(running: Int = 1, max: Int = 4) -> (MonitorModel, () -> [Mason_V1_Command]) {
        let m = MonitorModel()
        var sent: [Mason_V1_Command] = []
        m.sender = { sent.append($0) }
        m.nodes = NodesSnapshot(json: """
        {"enabled": true, "nodes": [{"name": "marmot", "nid": "n1", "paired": true, "usable": true,
          "jobs": {"running": \(running), "max": \(max)}}]}
        """)
        return (m, { sent })
    }

    @MainActor
    func testTheStepperPostsTheNewLimitForTheNode() throws {
        let (m, sent) = jobsModel()
        m.stepNodeMaxJobs("marmot", by: 1)
        m.stepNodeMaxJobs("marmot", by: -1)
        let first = try XCTUnwrap(sent().first)
        XCTAssertEqual(first.raw.method, "POST")
        XCTAssertEqual(first.raw.path, "/nodes/settings")
        XCTAssertEqual(first.raw.json, #"{"max_jobs":5,"name":"marmot"}"#)
        XCTAssertEqual(first.id, "node-max-jobs:marmot")
        XCTAssertEqual(sent()[1].raw.json, #"{"max_jobs":3,"name":"marmot"}"#)
    }

    @MainActor
    func testTheCeilingsBuildTheExpectedJsonAndStayInRange() throws {
        let (m, sent) = jobsModel()
        m.setNodeCeiling("marmot", key: "max_other_cpu_pct", 60)
        m.setNodeCeiling("marmot", key: "max_swap_used_gb", 8)
        m.setNodeCeiling("marmot", key: "max_other_cpu_pct", 0)
        m.setNodeCeiling("marmot", key: "max_other_cpu_pct", 101)
        m.setNodeCeiling("marmot", key: "max_swap_used_gb", -1)
        m.setNodeCeiling("marmot", key: "min_disk_free_gb", 5)
        XCTAssertEqual(sent().count, 2)
        XCTAssertEqual(sent()[0].raw.json, #"{"max_other_cpu_pct":60,"name":"marmot"}"#)
        XCTAssertEqual(sent()[1].raw.json, #"{"max_swap_used_gb":8,"name":"marmot"}"#)
        XCTAssertEqual(sent()[0].id, "node-setting:marmot")
        // A refusal shows its error under the card.
        var no = Mason_V1_CommandResult()
        no.id = "node-setting:marmot"; no.ok = false
        no.error = "daemon.toml: nodes.marmot.max_other_cpu_pct must be a whole number from 1 to 100"
        m.handle(result: no)
        XCTAssertEqual(m.nodeNotices["marmot"], no.error)
    }

    func testOnlyAPairedNodesCardCarriesTheControl() {
        let snap = NodesSnapshot(json: """
        {"enabled": true, "nodes": [{"name": "marmot", "paired": true, "jobs": {"running": 2, "max": 2},
          "settings": {"max_other_cpu_pct": 50, "max_swap_used_gb": 4}},
          {"name": "found", "paired": false}]}
        """)
        var node = HostView(); node.kind = "node"; node.name = "marmot"
        var local = HostView(); local.kind = "local"; local.name = "marmot"
        var github = HostView(); github.kind = "github"
        var unpaired = HostView(); unpaired.kind = "node"; unpaired.name = "found"
        let row = NodeRow.forHost(node, in: snap)
        XCTAssertEqual(row?.jobsOfLimit, "2 of 2")
        XCTAssertEqual(row?.canSetCeilings, true)
        XCTAssertEqual(row?.maxSwapUsedGb, 4)
        XCTAssertNil(NodeRow.forHost(local, in: snap))
        XCTAssertNil(NodeRow.forHost(github, in: snap))
        XCTAssertNil(NodeRow.forHost(unpaired, in: snap))
        XCTAssertNil(NodeRow.forHost(node, in: nil))
    }

    @MainActor
    func testTheLimitStopsAtOneAndSixtyFour() {
        let (low, sentLow) = jobsModel(running: 0, max: 1)
        low.stepNodeMaxJobs("marmot", by: -1)
        XCTAssertTrue(sentLow().isEmpty)
        let (high, sentHigh) = jobsModel(running: 0, max: 64)
        high.stepNodeMaxJobs("marmot", by: 1)
        XCTAssertTrue(sentHigh().isEmpty)
    }

    @MainActor
    func testTheSavedLineShowsTheDaemonsNoteAndARefusalShowsItsError() {
        let (m, sent) = jobsModel()
        var ok = Mason_V1_CommandResult()
        ok.id = "node-max-jobs:marmot"; ok.ok = true
        ok.json = #"{"note": "saved; marmot takes up to 12 from its next poll"}"#
        m.handle(result: ok)
        XCTAssertEqual(m.nodeNotices["marmot"], "saved; marmot takes up to 12 from its next poll")
        XCTAssertFalse(sent().isEmpty, "the list is read again")
        var no = Mason_V1_CommandResult()
        no.id = "node-max-jobs:marmot"; no.ok = false
        no.error = "daemon.toml: nodes.marmot.max_jobs must be a whole number from 1 to 64"
        m.handle(result: no)
        XCTAssertEqual(m.nodeNotices["marmot"], no.error)
    }

    func testALimitUnderTheJobsRunningSaysTheyCarryOn() throws {
        let busy = NodesSnapshot(json: #"{"nodes": [{"name": "m", "paired": true, "jobs": {"running": 5, "max": 3}}]}"#)
        XCTAssertTrue(try XCTUnwrap(busy.nodes[0].lowerThanRunning).contains("they carry on, and new jobs wait"))
        let fine = NodesSnapshot(json: #"{"nodes": [{"name": "m", "paired": true, "jobs": {"running": 3, "max": 3}}]}"#)
        XCTAssertNil(fine.nodes[0].lowerThanRunning)
    }
}
