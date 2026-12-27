import AppKit

class Dialog: NSPanel {
    init(title: String, width: CGFloat, height: CGFloat) {
        super.init(contentRect: NSRect(x: 0, y: 0, width: width, height: height),
                   styleMask: [.titled, .closable], backing: .buffered, defer: false)
        self.title = tr(title)
        isReleasedWhenClosed = false
        hidesOnDeactivate = false
        collectionBehavior = [.fullScreenNone, .fullScreenDisallowsTiling]
        contentMinSize = contentView!.frame.size
        contentMaxSize = contentMinSize
    }

    override func cancelOperation(_ sender: Any?) { performClose(sender) }
}

final class GameLogPanel: Dialog {
    private struct Report: Decodable {
        let kind: String
        let code: Int?
        let output: String
        let truncated: Bool
    }

    init() {
        super.init(title: "Журнал игры", width: 590, height: 386)
        var report: Report?
        if let raw = hsw_report() {
            defer { hsw_free(raw) }
            report = try? JSONDecoder().decode(Report.self, from: Data(String(cString: raw).utf8))
        }
        let reasons = ["signal":"Системный сигнал", "oom":"Недостаточно памяти", "jvm":"Ошибка запуска JVM",
                       "modConflict":"Конфликт модов", "fabricError":"Ошибка Fabric Loader"]
        let kind = report?.kind ?? ""
        var summary = tr(reasons[kind] ?? "Игра завершилась с ошибкой")
        if let code = report?.code {
            if kind != "signal" { summary += " · " + tr("Код выхода") }
            summary += " " + String(code)
        }
        let label = NSTextField(labelWithString: summary)
        label.font = .systemFont(ofSize: 14, weight: .semibold)
        label.frame = NSRect(x: 16, y: 345, width: 558, height: 24)
        contentView?.addSubview(label)
        let scroll = NSTextView.scrollableTextView()
        scroll.frame = NSRect(x: 16, y: 53, width: 558, height: 285)
        scroll.borderType = .bezelBorder
        let text = scroll.documentView as! NSTextView
        text.isEditable = false
        text.isSelectable = true
        text.font = .monospacedSystemFont(ofSize: 11, weight: .regular)
        text.textContainerInset = NSSize(width: 6, height: 6)
        let output = report?.output ?? ""
        text.string = (report?.truncated == true ? tr("Ранние записи пропущены") + "\n" : "")
            + (output.isEmpty ? tr("Нет вывода") : output)
        contentView?.addSubview(scroll)
        let folder = NSButton(title: tr("Открыть папку логов"), target: self, action: #selector(openLogs))
        folder.frame = NSRect(x: 10, y: 10, width: 180, height: 32)
        contentView?.addSubview(folder)
        let done = NSButton(title: tr("Закрыть"), target: self, action: #selector(performClose(_:)))
        done.keyEquivalent = "\r"
        done.frame = NSRect(x: 480, y: 10, width: 100, height: 32)
        contentView?.addSubview(done)
    }

    @objc private func openLogs() {
        guard let url = Bundle.main.resourceURL?.appendingPathComponent("Data/minecraft/logs") else { return }
        do {
            try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
            if !NSWorkspace.shared.open(url) { NSSound.beep() }
        } catch { NSSound.beep() }
    }
}
