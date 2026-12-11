# 2138: the iPhone root is a tab bar of four tabs

Decision: `PhoneRootView` shows a `TabView` (Home, Tasks, Landing, More), each tab its own `NavigationStack` over `PhoneTabNav` (MonitorCore). `PhoneTab.owning` maps every `Page` by an exhaustive switch, so a new page must pick a tab to compile.
Why: the single sidebar stack was long, had no search and buried what needs the owner. Four tabs stay inside the five-tab cap.
Not changed: `PhoneLayout.sidebarOrder`, `model.phoneNav` (pad layout, RootChoiceTests), the Compose core and `clients/features.toml`.
