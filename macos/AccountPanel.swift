import AppKit

final class AccountPanel: Dialog {
  private let note = NSTextField(wrappingLabelWithString: "")
  private let commit: (Profile?) -> Void
  private let titleLabel = NSTextField(labelWithString: "")
  private let detail = NSTextField(labelWithString: "")
  private let save = NSButton()
  private let unlink = NSButton()
  private let spinner = NSProgressIndicator()
  private var bound: Profile?
  private var again = false
  private var busy = false
  private var closing = false
  private var quitting = false

  init(commit: @escaping (Profile?) -> Void) {
    self.commit = commit
    super.init(title: "Аккаунт", width: 410, height: 192)
    let form = FlippedView(frame: NSRect(x: 0, y: 0, width: 410, height: 192))
    contentView = form
    func place(_ view: NSView, _ x: CGFloat, _ y: CGFloat, _ w: CGFloat, _ h: CGFloat) {
      form.addSubview(view)
      view.frame = view.frame(forAlignmentRect: NSRect(x: x, y: y, width: w, height: h))
    }

    let heading = NSTextField(labelWithString: tr("Лицензия"))
    heading.font = .systemFont(ofSize: 14, weight: .semibold)
    place(heading, 20, 13, 370, 22)
    titleLabel.stringValue = "Minecraft: Java Edition"
    place(titleLabel, 20, 45, 370, 17)
    detail.font = .systemFont(ofSize: 13, weight: .semibold)
    detail.lineBreakMode = .byTruncatingTail
    place(detail, 20, 67, 345, 22)
    spinner.style = .spinning
    spinner.controlSize = .small
    spinner.isDisplayedWhenStopped = false
    place(spinner, 370, 68, 16, 16)
    note.font = .systemFont(ofSize: 12)
    place(note, 20, 97, 370, 46)
    let cancel = NSButton(title: tr("Отмена"), target: self, action: #selector(performClose(_:)))
    save.target = self
    save.action = #selector(saveProfile)
    unlink.title = tr("Отвязать")
    unlink.target = self
    unlink.action = #selector(confirmUnlink)
    place(unlink, 18, 153, 110, 22)
    save.keyEquivalent = "\r"
    place(cancel, 182, 153, 92, 22)
    place(save, 278, 153, 114, 22)
    unlink.isHidden = true
    note.maximumNumberOfLines = 3
    save.title = tr("Войти")
    request("status")
  }

  private func request(_ op: String) {
    guard !busy else { return }
    busy = true
    unlink.isEnabled = false
    save.isEnabled = false
    spinner.startAnimation(nil)
    detail.stringValue = tr(op == "login" ? "Ожидание входа…" : "Проверка привязки…")
    note.textColor = .secondaryLabelColor
    note.stringValue = op == "login" ? tr("Завершите вход в системном браузере.") : ""
    Identity.run(op) { [self] reply in
      busy = false
      spinner.stopAnimation(nil)
      save.isEnabled = true
      unlink.isEnabled = true
      if reply.error == nil && op != "status" {
        commit(reply.profile)
        close()
      } else if closing {
        close()
      } else {
        if op == "status" { bound = reply.profile }
        let error = reply.error
        if ["authAgain", "authKey", "authCorrupt"].contains(error ?? "") {
          again = true
          bound = nil
        }
        unlink.isHidden = bound == nil && !again
        save.title = tr(bound != nil ? "Готово" : (again ? "Войти снова" : "Войти"))
        detail.stringValue =
          bound?.nickname ?? tr(again ? "Нужен повторный вход" : "Учётная запись Microsoft")
        if let error, error != "authMissing" {
          note.textColor = .systemRed
          note.stringValue = Identity.message(error)
        } else {
          note.textColor = .secondaryLabelColor
          note.stringValue = tr(
            bound == nil
              ? "Вход откроется в системном браузере. Пароль вводится только на сайте Microsoft."
              : "Учётная запись Microsoft привязана.")
        }
      }
      if quitting { NSApp.terminate(nil) }
    }
  }
  func canClose(quit: Bool = false) -> Bool {
    guard busy else { return true }
    closing = true
    quitting = quitting || quit
    hsw_cancel()
    return false
  }
  @objc private func confirmUnlink() {
    let alert = NSAlert()
    alert.messageText = tr("Отвязать Microsoft?")
    alert.informativeText = tr(
      "Данные входа удалятся только из лаунчера. Учётная запись Microsoft сохранится.")
    alert.addButton(withTitle: tr("Отмена"))
    alert.addButton(withTitle: tr("Отвязать")).hasDestructiveAction = true
    alert.beginSheetModal(for: self) { [weak self] result in
      if result == .alertSecondButtonReturn { self?.request("unlink") }
    }
  }

  @objc private func saveProfile() {
    guard !busy else { return }
    if let bound { commit(bound); close() }
    else { request("login") }
  }
}
