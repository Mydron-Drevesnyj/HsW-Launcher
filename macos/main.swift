import Foundation
import AppKit
@MainActor
final class Launcher: NSObject, NSApplicationDelegate, NSWindowDelegate {
    private var dialog: Dialog?
    private lazy var mainView = MainView(target: self)
    private var inGame = false
    private var running = false
    private var quitting = false
    private var cancelled = false
    private var waitingForPlay = false
    private var resumingPlay = false
    private var saved: Settings?
    private var profile: Profile?
    private var displayedLanguage: String?

    private let window = LauncherWindow(
        contentRect: NSRect(origin: .zero, size: MainView.initialSize),
        styleMask: [.titled, .closable, .miniaturizable],
        backing: .buffered, defer: false)

    private func menus() {
        let menu = NSMenu()
        let appMenu = NSMenu()
        menu.addItem(withTitle: "HsW Launcher", action: nil, keyEquivalent: "").submenu = appMenu
        appMenu.addItem(withTitle: tr("Завершить HsW Launcher"),
                        action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        let fileMenu = NSMenu(title: tr("Файл"))
        menu.addItem(withTitle: tr("Файл"), action: nil, keyEquivalent: "").submenu = fileMenu
        fileMenu.addItem(withTitle: tr("Закрыть"), action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")
        let edit = NSMenu(title: tr("Правка"))
        menu.addItem(withTitle: edit.title, action: nil, keyEquivalent: "").submenu = edit
        for (name, action, key) in [
            ("Вырезать", #selector(NSText.cut(_:)), "x"), ("Копировать", #selector(NSText.copy(_:)), "c"),
            ("Вставить", #selector(NSText.paste(_:)), "v"), ("Выбрать всё", #selector(NSText.selectAll(_:)), "a")
        ] {
            edit.addItem(withTitle: tr(name), action: action, keyEquivalent: key)
        }
        NSApp.mainMenu = menu
    }

    func applicationDidFinishLaunching(_ notification: Notification) {

        hsw_auth_platform(identityPlatform)
        window.title = "HsW Launcher 1.8.3 Public Edition"
        window.isReleasedWhenClosed = false
        window.collectionBehavior = [.fullScreenNone, .fullScreenDisallowsTiling]
        window.standardWindowButton(.zoomButton)?.isEnabled = false
        window.isMovable = true
        window.tabbingMode = .disallowed
        window.delegate = self
        window.contentView = mainView
        window.contentMinSize = MainView.initialSize
        window.contentMaxSize = MainView.initialSize
        window.center()
        if let root = Bundle.main.resourceURL?.appendingPathComponent("Data").path {
            root.withCString { hsw_session($0, ProcessInfo.processInfo.physicalMemory / 1048576) }
        }
        let initial = core("load")

        saved = initial.settings
        if let saved { display(saved) }
        showWindow()

        if hsw_probe() == 0 || saved == nil {
            let alert = NSAlert()
            alert.messageText = UI.message("request")
            alert.beginSheetModal(for: window) { _ in NSApp.terminate(nil) }
            return
        }
        if let error = initial.error {
            let alert = NSAlert()
            alert.messageText = UI.message(error, limit: initial.limit)
            alert.addButton(withTitle: tr("Настройки…"))
            alert.addButton(withTitle: tr("Закрыть"))
            alert.beginSheetModal(for: window) { [weak self] response in
                if response == .alertFirstButtonReturn { self?.settings() }
            }
        }
        running = true
        Identity.run("status") { [self] value in
            running = false
            profile = value.profile
            mainView.showPlayer(profile)
            if quitting { NSApp.terminate(nil); return }
            if initial.error == nil { begin(0) }
        }
    }

    private func display(_ value: Settings) {
        if displayedLanguage != value.language {
            displayedLanguage = value.language
            UI.language = value.language
            menus()
            mainView.preparation(waitingForPlay ? "play" : "idle", active: false)
            mainView.showPlayer(profile)
        }
        switch value.theme {
        case .auto: NSApp.appearance = nil
        case .light: NSApp.appearance = NSAppearance(named: .aqua)
        case .dark: NSApp.appearance = NSAppearance(named: .darkAqua)
        }
    }

    @objc func settings() {
        guard let saved else { return }
        present(SettingsPanel(initial: saved, preview: { [weak self] in self?.display($0) },
                              commit: { [weak self] in self?.saved = $0 }))
    }
    @objc func account() {
        present(AccountPanel { [weak self] value in
            if value == nil { self?.waitingForPlay = false; self?.mainView.preparation("idle", active: false) }
            self?.profile = value
            self?.mainView.showPlayer(value)
        })
    }

    @objc func update() {
        guard !inGame else { return }
        if let event = NSApp.currentEvent, [.leftMouseDown, .leftMouseUp].contains(event.type),
           event.clickCount > 1 { return }
        if running { cancelWork(); return }
        guard dialog == nil else { return }
        guard profile?.ready == true else { account(); return }
        begin(waitingForPlay ? 4 : 1)
    }

    private func begin(_ mode: Int32) {
        guard !running, Preparation.start(mode) else { return }
        running = true
        cancelled = false
        resumingPlay = waitingForPlay
        waitingForPlay = false
        progress(mode == 0 ? "recover" : "updates", -1)
    }

    private func cancelWork() {
        guard running && !inGame else { return }
        cancelled = true
        hsw_cancel()
    }

    func progress(_ stage: String, _ value: Int) {
        if stage == "playing" {
            inGame = true
            quitting = false
            window.orderOut(nil)
            return
        }
        if running && !cancelled { mainView.preparation(stage, value, active: true) }
    }

    func finished(_ result: String) {
        let restore = inGame
        inGame = false
        running = false
        if result.hasPrefix("auth") && !cancelled && !quitting {
            waitingForPlay=resumingPlay
            mainView.preparation(waitingForPlay ? "play" : "idle",active:false)
            let alert=NSAlert()
            alert.messageText=tr("Лицензия")
            alert.informativeText=Identity.message(result)
            alert.addButton(withTitle:tr("Аккаунт…"))
            alert.addButton(withTitle:tr("Повторить"))
            alert.addButton(withTitle:tr("Отмена"))
            alert.beginSheetModal(for:window){[weak self] choice in
                if choice == .alertFirstButtonReturn {self?.account()}
                if choice == .alertSecondButtonReturn {self?.update()}
            }
            return
        }
        if restore && profile?.kind=="license" {
            Identity.run("status"){ [weak self] reply in
                guard let self, let current=reply.profile,self.profile?.kind=="license" else{return}
                self.profile=current
                self.mainView.showPlayer(current)
            }
        }
        let state = restore && ["returned","gameCrash"].contains(result) ? "idle" : (cancelled ? "cancel" : result)
        waitingForPlay = ["play"].contains(state)
        mainView.preparation(state, active: false)
        mainView.showPlayer(profile)
        if quitting { NSApp.terminate(nil); return }
        if restore { showWindow() }
        if result == "gameCrash" { present(GameLogPanel()) }
        if !["idle","returned","play","cancel","gameCrash","account"].contains(state)
            && !state.hasPrefix("full|") && !state.hasPrefix("base|") && window.isVisible {
            let alert = NSAlert()
            (alert.messageText,alert.informativeText) = Preparation.text(state)
            alert.beginSheetModal(for: window)
        }
        if state == "account" && window.isVisible { account() }
    }

    func applicationWillTerminate(_ notification: Notification) {
        hsw_session(nil, 0)
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        if let panel = dialog as? AccountPanel, !panel.canClose(quit:true) {return .terminateCancel}
        if inGame { return .terminateCancel }
        guard running else { return .terminateNow }
        quitting = true
        cancelWork()
        // Avoid a modal termination loop while the worker is posting its last callback.
        return .terminateCancel
    }

    private func present(_ create: @autoclosure () -> Dialog) {
        guard !running else { return }
        if let dialog {
            dialog.makeKeyAndOrderFront(nil)
            return
        }
        let panel = create()
        panel.delegate = self
        dialog = panel
        window.addChildWindow(panel, ordered: .above)
        centerDialog()
        panel.makeKeyAndOrderFront(nil)
        panel.makeFirstResponder(nil)
    }

    private func centerDialog() {
        guard let dialog else { return }
        dialog.setFrameOrigin(NSPoint(x: round(window.frame.midX - dialog.frame.width / 2),
                                      y: round(window.frame.midY - dialog.frame.height / 2)))
    }

    func windowShouldZoom(_ window: NSWindow, toFrame newFrame: NSRect) -> Bool { false }

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        if let panel = dialog as? AccountPanel { return panel.canClose() }
        guard let panel = dialog as? SettingsPanel else { return true }
        return panel.apply()
    }

    func windowDidResize(_ notification: Notification) {
        if notification.object as? NSWindow === window { centerDialog() }
    }

    func windowWillClose(_ notification: Notification) {
        if notification.object as? NSWindow === window {
            cancelWork()
            dialog?.delegate = nil
            dialog?.close()
            dialog = nil
        } else if let dialog, notification.object as? NSWindow === dialog {
            window.removeChildWindow(dialog)
            self.dialog = nil
            window.makeKeyAndOrderFront(nil)
        }
    }

    private func showWindow() {
        if window.isMiniaturized { window.deminiaturize(nil) }
        window.makeKeyAndOrderFront(nil)
        dialog?.makeKeyAndOrderFront(nil)
        NSApp.activate()
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows: Bool) -> Bool {
        if !inGame { showWindow() }
        return false
    }
}

if CommandLine.arguments.dropFirst().first == "--probe-core" {
    let value = hsw_probe()
    print(String(format: "0x%08X", value))
    exit(value == 0 ? 1 : 0)
}

// Also guard direct executable launches, which bypass Launch Services.
let lockURL = FileManager.default.temporaryDirectory.appendingPathComponent("com.hsw.launcher.publicedition.lock")
let lockFD = open(lockURL.path, O_CREAT | O_RDWR | O_NOFOLLOW | O_CLOEXEC, 0o600)
if lockFD < 0 || flock(lockFD, LOCK_EX | LOCK_NB) != 0 {
    if lockFD >= 0 && errno == EWOULDBLOCK { exit(0) }
    let failure = NSError(domain: NSPOSIXErrorDomain, code: Int(errno))
    NSAlert(error: failure).runModal()
    exit(1)
}
let app = NSApplication.shared
let delegate = Launcher()
app.delegate = delegate
app.setActivationPolicy(.regular)
app.run()
