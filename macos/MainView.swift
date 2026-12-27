import AppKit

final class Valley: NSView {
    private let day = NSImage(named: "bibiks-valley-day")
    private let night = NSImage(named: "bibiks-valley-night")

    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        needsDisplay = true
    }

    override func draw(_ dirtyRect: NSRect) {
        guard let context = NSGraphicsContext.current else { return }
        context.saveGraphicsState()
        context.imageInterpolation = .none
        let dark = effectiveAppearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
        (dark ? night : day)?.draw(in: bounds, from: .zero, operation: .copy,
                                   fraction: 1, respectFlipped: true,
                                   hints: [.interpolation: NSImageInterpolation.none.rawValue])
        context.restoreGraphicsState()
    }
}

final class FlippedView: NSView {
    override var isFlipped: Bool { true }
}

final class LauncherWindow: NSWindow {
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        if event.keyCode == 53, let main = contentView as? MainView, main.busy {
            main.update.performClick(nil)
            return true
        }
        if event.type == .keyDown, [36, 76].contains(event.keyCode),
           event.modifierFlags.intersection([.command, .control, .option, .shift]).isEmpty {
            if let button = firstResponder as? NSButton {
                button.performClick(nil)
                return true
            }
            if !(firstResponder is NSControl), let main = contentView as? MainView {
                main.update.performClick(nil)
                return true
            }
        }
        return super.performKeyEquivalent(with: event)
    }
}

final class MainView: NSView {
    override var isFlipped: Bool { true }
    private let body = FlippedView()
    let valley = Valley()
    private let heading = NSTextField(labelWithString: "He's Waiting · Minecraft не установлен")
    private let status = NSTextField(labelWithString: "")
    private let dot = NSView()
    private let server = core("server").server
    private let player = NSTextField(labelWithString: "Игрок")
    private let method = NSTextField(labelWithString: "")
    private let name = NSTextField(labelWithString: "Не выбран")
    private let bar = MeasuredProgress()
    private let activity = NSProgressIndicator()
    private let percent = NSTextField(labelWithString: "")
    private(set) var busy = false
    private let divider = NSBox()
    private let actions = NSStackView()
    let update = NSButton(title: "Обновить", target: nil, action: nil)
    private static let tahoe = ProcessInfo.processInfo.operatingSystemVersion.majorVersion >= 26
    private static let footer: CGFloat = tahoe ? 61 : 53
    private static let details: CGFloat = tahoe ? 116 : 114
    static let initialSize = NSSize(width: 600, height: 180 + details + footer)

    init(target: Launcher) {
        super.init(frame: NSRect(origin: .zero, size: Self.initialSize))
        addSubview(body)
        body.addSubview(valley)
        valley.setAccessibilityElement(true)
        valley.setAccessibilityRole(.image)
        valley.setAccessibilityLabel("Волк у хижины на берегу реки")
        for label in [heading, status, player, name, method] {
            body.addSubview(label)
            label.font = .systemFont(ofSize: 13)
        }
        heading.attributedStringValue = NSAttributedString(string: heading.stringValue, attributes: [
            .font: NSFont.systemFont(ofSize: 17, weight: .semibold),
            .kern: -0.25
        ])
        body.addSubview(dot)
        dot.wantsLayer = true
        dot.layer?.cornerRadius = 4.5
        dot.layer?.backgroundColor = (server?.online == true ? NSColor.systemGreen : NSColor.systemRed).cgColor
        status.textColor = .secondaryLabelColor
        method.textColor = .secondaryLabelColor
        name.lineBreakMode = .byTruncatingTail
        name.usesSingleLineMode = true
        name.font = .systemFont(ofSize: 13, weight: .semibold)
        activity.style = .bar
        activity.isIndeterminate = true
        bar.style = .bar
        bar.isIndeterminate = false
        bar.minValue = 0
        bar.maxValue = 100
        percent.alignment = .right
        percent.font = .monospacedDigitSystemFont(ofSize: 13, weight: .regular)
        for item in [bar,activity,percent] as [NSView] {
            item.isHidden = true
            body.addSubview(item)
        }
        divider.boxType = .separator
        addSubview(divider)
        actions.spacing = 8
        actions.alignment = .centerY
        addSubview(actions)
        for (title, symbol, width, selector) in [
            ("Настройки…", "gearshape", 123, #selector(Launcher.settings)),
            ("Аккаунт…", "person.crop.circle", 104, #selector(Launcher.account))
        ] {
            let button = NSButton(title: title, target: target, action: selector)
            button.image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)
            button.imagePosition = .imageLeading
            button.bezelStyle = .rounded
            actions.addArrangedSubview(button)
            button.widthAnchor.constraint(equalToConstant: CGFloat(width)).isActive = true
        }
        update.target = target
        update.action = #selector(Launcher.update)
        update.bezelStyle = .rounded
        update.keyEquivalent = "\r"
        addSubview(update)
    }

    private var installedTitle: String?

    func preparation(_ stage: String, _ value: Int = -1, active: Bool) {
        let state = stage.split(separator: "|")
        if state.count == 3 && (state[0] == "base" || state[0] == "full") {
            installedTitle = "He's Waiting · Minecraft Fabric \(state[1])"
        }
        busy = active
        for item in [player,name,method] { item.isHidden = active }
        for item in actions.arrangedSubviews { (item as? NSButton)?.isEnabled = !active }
        // Keep the native indefinite animation off the measured track.
        let unknown = active && value < 0
        if activity.isHidden == unknown {
            activity.isHidden = !unknown
            if unknown { activity.startAnimation(nil) }
            else { activity.stopAnimation(nil) }
        }
        bar.isHidden = !active || unknown
        percent.isHidden = bar.isHidden
        if !bar.isHidden {
            bar.doubleValue = Double(value)
            bar.needsDisplay = true
            percent.stringValue = "\(value)%"
        }
        if !active { localize() }
        dot.isHidden = active
        if active && !stage.hasPrefix("base|") && !stage.hasPrefix("full|") {
            let (title,detail) = Preparation.text(stage)
            heading.attributedStringValue = NSAttributedString(string: title, attributes: [
                .font: NSFont.systemFont(ofSize: 17, weight: .semibold), .kern: -0.25])
            status.stringValue = detail
        }
        status.toolTip = status.stringValue
        update.title = tr(active ? "Отменить" : (stage == "play" ? "Играть" : "Обновить"))
        needsLayout = true
    }

    func showPlayer(_ profile: Profile?) {
        name.stringValue = profile?.nickname ?? tr("Не выбран")
        method.stringValue = profile == nil ? "" : "· " + tr("Лицензия")
        needsLayout = true
    }

    func localize() {
        heading.attributedStringValue = NSAttributedString(string: installedTitle ?? tr("He's Waiting · Minecraft не установлен"),
            attributes: [.font: NSFont.systemFont(ofSize: 17, weight: .semibold), .kern: -0.25])
        valley.setAccessibilityLabel(tr("Волк у хижины на берегу реки"))
        status.stringValue = server?.text ?? tr("Сервер недоступен")
        player.stringValue = tr("Игрок")
        for (button, key) in zip(actions.arrangedSubviews, ["Настройки…", "Аккаунт…"]) {
            (button as? NSButton)?.title = tr(key)
        }
        update.title = tr("Обновить")
        needsLayout = true
    }

    required init?(coder: NSCoder) { fatalError() }

    override func draw(_ dirtyRect: NSRect) {
        guard !Self.tahoe, !NSWorkspace.shared.accessibilityDisplayShouldIncreaseContrast else {
            super.draw(dirtyRect)
            return
        }
        let night = effectiveAppearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
        let color = night
            ? NSColor(srgbRed: 41/255, green: 41/255, blue: 43/255, alpha: 1)
            : NSColor(srgbRed: 246/255, green: 246/255, blue: 246/255, alpha: 1)
        color.setFill()
        dirtyRect.fill()
    }

    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        needsDisplay = true
    }

    override func layout() {
        super.layout()
        let width = bounds.width
        let footerY = bounds.height - Self.footer
        let bannerHeight = width * 0.3
        body.frame.size = NSSize(width: width, height: bannerHeight + Self.details)
        valley.frame = NSRect(x: 0, y: 0, width: width, height: bannerHeight)
        func place(_ label: NSTextField, _ x: CGFloat, _ center: CGFloat) {
            label.sizeToFit()
            label.frame.origin = NSPoint(x: x - 2, y: round(bannerHeight + center - label.frame.height / 2))
        }
        place(heading, 21, 27.5)
        dot.frame = NSRect(x: 23, y: bannerHeight + 46, width: 9, height: 9)
        place(status, busy ? 21 : 40, 50.5)
        status.frame.size.width = min(status.frame.width,width-38)
        let y = round(bannerHeight + 85.5)
        activity.frame = NSRect(x: 21, y: y-6, width: width-42, height: 12)
        bar.frame = NSRect(x: 21, y: y-6, width: width-96, height: 12)
        percent.frame = NSRect(x: width-65, y: y-9, width: 46, height: 18)
        place(player, 21, 85.5)
        place(name, player.frame.maxX - 2 + 9, 85.5)
        method.sizeToFit()
        let available = width - 21 - name.frame.minX - method.frame.width - 6
        name.frame.size.width = min(name.frame.width, available)
        place(method, name.frame.maxX + 5, 85.5)
        divider.frame = NSRect(x: 0, y: footerY, width: width, height: 1)
        let mid = footerY + (Self.footer + 1) / 2
        let size = actions.fittingSize
        actions.frame = NSRect(x: 21, y: round(mid - size.height / 2), width: size.width, height: size.height)
        let height = update.intrinsicContentSize.height
        update.frame = update.frame(forAlignmentRect: NSRect(x: width - 142, y: round(mid - height / 2),
                                                            width: 121, height: height))
    }
}

// AppKit may suspend the determinate bar's internal animation in a background
// workspace. Paint the same six-point track from the reported value directly.
private final class MeasuredProgress: NSProgressIndicator {
    override func draw(_ dirtyRect: NSRect) {
        let track = NSRect(x: bounds.minX, y: bounds.midY - 3, width: bounds.width, height: 6)
        let outline = NSBezierPath(roundedRect: track, xRadius: 3, yRadius: 3)
        NSColor.labelColor.withAlphaComponent(0.08).setFill()
        outline.fill()
        let width = track.width * CGFloat(doubleValue / maxValue)
        guard width > 0 else { return }
        let fill = NSRect(origin: track.origin, size: NSSize(width: width, height: track.height))
        let tint = window?.isKeyWindow == true ? NSColor.controlAccentColor : NSColor.tertiaryLabelColor
        tint.setFill()
        NSBezierPath(roundedRect: fill, xRadius: 3, yRadius: 3).fill()
    }
}
