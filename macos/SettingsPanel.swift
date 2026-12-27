import AppKit

private final class Group: NSView {
    override var isFlipped: Bool { true }
    override func draw(_ dirtyRect: NSRect) {
        let border = NSBezierPath(roundedRect: bounds.insetBy(dx: 0.5, dy: 0.5), xRadius: 9, yRadius: 9)
        NSColor.controlBackgroundColor.withAlphaComponent(0.72).setFill()
        border.fill()
        NSColor.separatorColor.setStroke()
        border.stroke()
    }
}

private final class MemorySlider: NSSlider {
    private let captureRadius: CGFloat = 5
    private let releaseRadius: CGFloat = 8

    override func mouseDown(with event: NSEvent) {
        guard isEnabled, let window, numberOfTickMarks > 1 else {
            super.mouseDown(with: event)
            return
        }
        // Absolute positions avoid carrying a previous snap into the next interval.
        let marks = (0..<numberOfTickMarks).map { rectOfTickMark(at: $0).midX }
        var held: Int?
        var current = event
        while true {
            let x = convert(current.locationInWindow, from: nil).x
            if let index = held, abs(x - marks[index]) > releaseRadius { held = nil }
            if held == nil {
                held = marks.firstIndex { abs(x - $0) <= captureRadius }
            }
            if let index = held {
                doubleValue = tickMarkValue(at: index)
            } else {
                // AppKit rounds tick rectangles, so adjacent spans can differ slightly.
                let upper = marks.firstIndex { $0 >= x } ?? marks.count - 1
                if upper == 0 || x >= marks[marks.count - 1] {
                    doubleValue = tickMarkValue(at: upper)
                } else {
                    let left = marks[upper - 1]
                    let fraction = (x - left) / (marks[upper] - left)
                    let start = tickMarkValue(at: upper - 1)
                    doubleValue = start + fraction * (tickMarkValue(at: upper) - start)
                }
            }
            sendAction(action, to: target)
            guard current.type != .leftMouseUp,
                  let next = window.nextEvent(matching: [.leftMouseDragged, .leftMouseUp]) else { break }
            current = next
        }
    }
}

final class SettingsPanel: Dialog, NSTextFieldDelegate {
    private let original: Settings
    private var draft: Settings
    private let previewAppearance: (Settings) -> Void
    private let commit: (Settings) -> Void
    let scroll = NSScrollView()
    let document = FlippedView()
    let auto = NSSwitch()
    private let systemTheme = NSButton(radioButtonWithTitle: "", target: nil, action: nil)
    private let lightTheme = NSButton(radioButtonWithTitle: "", target: nil, action: nil)
    private let darkTheme = NSButton(radioButtonWithTitle: "", target: nil, action: nil)
    let languages = NSPopUpButton()
    let managed = NSButton(radioButtonWithTitle: "", target: nil, action: nil)
    let manual = NSButton(radioButtonWithTitle: "", target: nil, action: nil)
    let path = NSTextField(), memory = NSTextField(), flags = NSTextField()
    let slider: NSSlider = MemorySlider()
    private let browse = NSButton(), folder = NSButton(), copyButton = NSButton()
    private var runtime: Reply?
    private let javaNote = NSTextField(labelWithString: "")
    private let memoryNote = NSTextField(labelWithString: "")
    private let command = NSTextField(wrappingLabelWithString: "")
    private var localized: [(NSControl, String)] = []
    private var tickLabels: [NSButton] = []
    private var ticks: [Int] = []
    private let content = FlippedView()
    private var groups: [Group] = []

    init(initial: Settings, preview: @escaping (Settings) -> Void, commit: @escaping (Settings) -> Void) {
        original = initial
        draft = initial
        previewAppearance = preview
        self.commit = commit
        super.init(title: "Настройки", width: 506, height: 366)
        content.frame = NSRect(x: 0, y: 0, width: 506, height: 366)
        contentView = content
        scroll.frame = NSRect(x: 0, y: 0, width: 506, height: 312)
        scroll.drawsBackground = false
        scroll.hasVerticalScroller = true
        scroll.scrollerStyle = .overlay
        scroll.autohidesScrollers = true
        document.frame = NSRect(x: 0, y: 0, width: 464, height: 549)
        scroll.documentView = document
        content.addSubview(scroll)
        buildForm()
        buildFooter()
        populate()
        Thread.detachNewThread { [weak self] in
            let state = core("managed_java")
            DispatchQueue.main.async { [weak self] in
                self?.runtime = state
                self?.showManagedJava()
            }
        }
    }

    private func showManagedJava() {
        guard manual.state == .off else { return }
        javaNote.textColor = .secondaryLabelColor
        if let runtime {
            if runtime.runtime == "installed", let vendor = runtime.provider, let version = runtime.version {
                javaNote.stringValue = "\(vendor) · Java \(version)"
            } else if runtime.runtime == "absent" {
                javaNote.stringValue = tr("Java не установлена")
            } else {
                javaNote.textColor = .systemRed
                javaNote.stringValue = tr("Установка Java повреждена")
            }
        } else {
            javaNote.stringValue = tr("Проверка Java…")
        }
    }

    private func group(_ height: CGFloat) -> Group {
        let y = groups.last.map { $0.frame.maxY + 11 } ?? 8
        let view = Group(frame: NSRect(x: 18, y: y, width: 464, height: height))
        document.addSubview(view)
        groups.append(view)
        return view
    }

    private func add(_ item: NSControl, to parent: NSView, _ x: CGFloat, _ y: CGFloat,
                     _ width: CGFloat, _ height: CGFloat, _ label: String = "", _ action: Selector? = nil) {
        if let action { item.target = self; item.action = action }
        if !label.isEmpty { localized.append((item, label)) }
        parent.addSubview(item)
        item.frame = item.frame(forAlignmentRect: NSRect(x: x, y: y, width: width, height: height))
    }
    private func label(_ title: String, _ parent: NSView, _ x: CGFloat, _ y: CGFloat, _ width: CGFloat) {
        add(NSTextField(labelWithString: ""), to: parent, x, y, width, 18, title)
    }
    private func buildForm() {
        let options = group(78)
        label("Автоматически зайти в игру после проверки файлов", options, 13, 14, 382)
        label("Тема оформления", options, 13, 46, 190)
        add(auto, to: options, 410, 11, 40, 23, "", #selector(change))
        add(systemTheme, to: options, 212, 45, 60, 18, "Авто", #selector(changeTheme(_:)))
        add(lightTheme, to: options, 279, 45, 82, 18, "Светлая", #selector(changeTheme(_:)))
        add(darkTheme, to: options, 367, 45, 86, 18, "Тёмная", #selector(changeTheme(_:)))

        let language = group(46)
        label("Язык", language, 13, 15, 160)
        languages.addItems(withTitles: ["Русский", "English"])
        add(languages, to: language, 303, 12, 148, 22, "", #selector(change))

        let java = group(100)
        label("Java", java, 13, 13, 80)
        add(managed, to: java, 212, 12, 143, 18, "Автоматически", #selector(mode(_:)))
        add(manual, to: java, 367, 12, 86, 18, "Вручную", #selector(mode(_:)))
        for field in [path, memory, flags] {
            field.bezelStyle = .roundedBezel
            field.usesSingleLineMode = true
            field.lineBreakMode = .byTruncatingMiddle
            field.delegate = self
        }
        add(path, to: java, 13, 41, 341, 22)
        add(browse, to: java, 364, 42, 87, 20, "Обзор…", #selector(chooseJava))
        add(javaNote, to: java, 13, 73, 438, 17)
        let ram = group(104)
        label("Оперативная память", ram, 13, 14, 245)
        memory.alignment = .right
        add(memory, to: ram, 332, 10, 87, 22)
        label("МБ", ram, 426, 14, 28)
        slider.isContinuous = true
        slider.allowsTickMarkValuesOnly = false
        add(slider, to: ram, 26, 39, 412, 22, "", #selector(slide))
        add(memoryNote, to: ram, 13, 81, 438, 17)
        for note in [javaNote, memoryNote] { note.font = .systemFont(ofSize: 12) }

        let jvm = group(0)
        label("Строка запуска", jvm, 13, 13, 285)
        add(copyButton, to: jvm, 338, 11, 113, 20, "Копировать", #selector(copyCommand))
        add(flags, to: jvm, 13, 41, 438, 22)
        command.font = .monospacedSystemFont(ofSize: 12, weight: .regular)
        command.isSelectable = true
        command.lineBreakMode = .byCharWrapping
        add(command, to: jvm, 13, 74, 438, 0)
    }

    private func buildFooter() {
        let rule = NSBox()
        rule.boxType = .separator
        rule.frame = NSRect(x: 0, y: 312, width: 506, height: 1)
        content.addSubview(rule)
        add(NSButton(), to: content, 18, 329, 133, 20, "По умолчанию", #selector(reset))
        add(folder, to: content, 159, 329, 76, 20, "Папка", #selector(openFolder))
        add(NSButton(), to: content, 322, 329, 86, 20, "Отмена", #selector(revert))
        let ok = NSButton()
        add(ok, to: content, 416, 329, 72, 20, "ОК", #selector(performClose(_:)))
        ok.keyEquivalent = "\r"
    }

    private func localize() {
        title = tr("Настройки")
        for (control, key) in localized {
            if let button = control as? NSButton { button.title = tr(key) }
            else { control.stringValue = tr(key) }
        }
        auto.setAccessibilityLabel(tr("Автоматически зайти в игру после проверки файлов"))
        languages.setAccessibilityLabel(tr("Язык"))
        path.placeholderString = tr("Путь к Java")
        path.setAccessibilityLabel(tr("Путь к Java"))
        memory.setAccessibilityLabel(tr("Оперативная память"))
        slider.setAccessibilityLabel(tr("Оперативная память"))
        flags.placeholderString = tr("Дополнительные параметры JVM")
        flags.setAccessibilityLabel(tr("Строка запуска"))
        command.setAccessibilityLabel(tr("Предпросмотр"))
        folder.toolTip = tr("Открыть папку Minecraft")
        for group in groups { group.needsDisplay = true }
        for (b, n) in zip(tickLabels, ticks) {
            b.title = n % 1024 == 0 ? "\(n/1024) " + tr("ГБ") : "\(n) " + tr("МБ")
        }
    }

    private func populate() {
        auto.state = draft.auto_launch ? .on : .off
        setTheme(draft.theme)
        languages.selectItem(at: draft.language == "en" ? 1 : 0)
        path.stringValue = draft.java_path ?? ""
        memory.stringValue = String(draft.memory_mb)
        flags.stringValue = draft.jvm_arguments
        setManual(draft.java_mode == "manual")
        previewAppearance(draft)
        refresh("check")
        localize()
        scroll.contentView.scroll(to: .zero)
        scroll.reflectScrolledClipView(scroll.contentView)
    }
    private func setManual(_ enabled: Bool) {
        manual.state = enabled ? .on : .off
        managed.state = enabled ? .off : .on
        path.isEnabled = enabled
        browse.isEnabled = enabled
    }
    @objc private func mode(_ sender: NSButton) {
        setManual(sender === manual)
        refresh("check")
    }
    private func setTheme(_ mode: Settings.Theme) {
        draft.theme = mode
        systemTheme.state = mode == .auto ? .on : .off
        lightTheme.state = mode == .light ? .on : .off
        darkTheme.state = mode == .dark ? .on : .off
    }
    @objc private func changeTheme(_ sender: NSButton) {
        setTheme(sender === systemTheme ? .auto : sender === lightTheme ? .light : .dark)
        previewAppearance(draft)
    }
    @objc private func change() {
        draft.auto_launch = auto.state == .on
        draft.language = languages.indexOfSelectedItem == 1 ? "en" : "ru"
        previewAppearance(draft)
        localize()
        refresh("check")
    }
    @objc private func reset() {
        makeFirstResponder(nil)
        guard let defaults = core("defaults").settings else { alert("request"); return }
        draft = defaults
        populate()
    }
    @objc private func revert() {
        previewAppearance(original)
        close()
    }
    @objc private func slide() { refresh("preview", sliderValue: slider.doubleValue) }
    @objc private func tick(_ sender: NSButton) {
        makeFirstResponder(nil)
        refresh("preview", sliderValue: Double(sender.tag))
    }
    private func createTicks(_ values: [Int]) {
        ticks = values
        slider.minValue = 0
        slider.maxValue = Double(values.count - 1)
        slider.numberOfTickMarks = values.count
        for i in values.indices {
            let button = NSButton(title: "", target: self, action: #selector(tick(_:)))
            button.isBordered = false
            button.tag = i
            button.font = .systemFont(ofSize: 11)
            let center = slider.frame.minX + slider.rectOfTickMark(at: i).midX
            add(button, to: groups[3], center - 29, 60, 58, 17)
            tickLabels.append(button)
        }
    }
    @discardableResult
    private func refresh(_ op: String, sliderValue: Double? = nil) -> Reply {
        draft.java_mode = manual.state == .on ? "manual" : "automatic"
        draft.java_path = path.stringValue.isEmpty ? nil : path.stringValue
        draft.jvm_arguments = flags.stringValue
        let r = core(op, draft, memory: memory.stringValue, slider: sliderValue)
        if ticks.isEmpty, let points = r.ticks { createTicks(points) }
        if let value = r.settings {
            draft.memory_mb = value.memory_mb
            if sliderValue != nil {
                memory.stringValue = String(value.memory_mb)
                memory.currentEditor()?.string = memory.stringValue
            }
        }
        if let pos = r.position { slider.doubleValue = pos }
        let error = r.error ?? ""
        let javaError = error.hasPrefix("java")
        javaNote.textColor = javaError ? .systemRed : .secondaryLabelColor
        if javaError { javaNote.stringValue = UI.message(error) }
        else if manual.state == .off { showManagedJava() }
        else if let version = r.version { javaNote.stringValue = "Java \(version) · ARM64" }
        else if op != "preview" { javaNote.stringValue = "" }
        memoryNote.textColor = error == "memory" ? .systemRed : .secondaryLabelColor
        memoryNote.stringValue = error == "memory" ? UI.message(error, limit: r.limit)
            : "512 – \(r.limit ?? 0) " + tr("МБ")
        let jvmError = ["arguments", "sensitive", "length", "duplicate"].contains(error)
        command.textColor = jvmError ? .systemRed : .secondaryLabelColor
        command.stringValue = jvmError ? UI.message(error) : r.preview ?? ""
        command.toolTip = command.stringValue
        layoutPreview()
        copyButton.isEnabled = !(r.preview ?? "").isEmpty
        return r
    }

    private func layoutPreview() {
        guard let group = command.superview, let cell = command.cell, let font = command.font else { return }
        let bounds = NSRect(x: 0, y: 0, width: command.bounds.width, height: .greatestFiniteMagnitude)
        let line = ("M" as NSString).size(withAttributes: [.font: font]).height
        let height = ceil(max(line, cell.cellSize(forBounds: bounds).height))
        guard command.frame.height != height else { return }
        command.frame.size.height = height
        group.frame.size.height = command.frame.maxY + 10
        document.frame.size.height = group.frame.maxY + 12
    }

    func controlTextDidChange(_ notification: Notification) {
        if notification.object as? NSTextField === path { javaNote.stringValue = "" }
        refresh("preview")
    }
    func controlTextDidEndEditing(_ notification: Notification) {
        if notification.object as? NSTextField === path { refresh("check") }
    }
    func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        if selector == #selector(insertNewline(_:)) || selector == #selector(cancelOperation(_:)) {
            performClose(nil)
            return true
        }
        return false
    }

    func apply() -> Bool {
        let result = refresh("apply")
        if let code = result.error {
            if ["write","read","request"].contains(code) { alert(code); return false }
            let field = code == "memory" ? memory : (code.hasPrefix("java") ? path : flags)
            if let group = field.superview { document.scrollToVisible(group.frame) }
            field.selectText(nil)
            return false
        }
        guard let value = result.settings else { alert("request"); return false }
        commit(value)
        return true
    }
    private func alert(_ error: String) {
        let sheet = NSAlert()
        sheet.messageText = UI.message(error)
        sheet.addButton(withTitle: tr("ОК"))
        sheet.beginSheetModal(for: self)
    }
    @objc private func chooseJava() {
        let panel = NSOpenPanel()
        panel.title = tr("Выбрать Java")
        panel.canChooseFiles = true
        panel.canChooseDirectories = true
        panel.treatsFilePackagesAsDirectories = false
        panel.allowsMultipleSelection = false
        panel.beginSheetModal(for: self) { [weak self] result in
            guard let self, result == .OK, let url = panel.url else { return }
            self.path.stringValue = url.path
            let reply = self.refresh("check")
            if let normalized = reply.settings?.java_path { self.path.stringValue = normalized }
        }
    }
    @objc private func openFolder() {
        guard let path = core("folder").folder, NSWorkspace.shared.open(URL(fileURLWithPath: path))
        else { alert("folder"); return }
    }
    @objc private func copyCommand() {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(command.stringValue, forType: .string)
    }
}
