import AppKit
import Security

func identityPlatform(
  _ op: Int32, _ input: UnsafePointer<UInt8>?, _ count: UInt,
  _ output: UnsafeMutablePointer<UInt8>?, _ limit: UInt
) -> Int32 {
  guard let root = Foundation.Bundle.main.resourceURL?.appendingPathComponent("Data"), let input, let output,
    count <= 65536
  else { return VaultFailure.write.rawValue }
  let vault = AuthVault(root: root, service: "com.hsw.launcher.publicedition.auth")
  let data = Data(bytes: input, count: Int(count))
  do {
    switch op {
    case 1:
      guard limit >= 64, SecRandomCopyBytes(kSecRandomDefault, 64, output) == errSecSuccess else {
        throw VaultFailure.denied
      }
      return 64
    case 2:
      guard let url = URL(string: String(decoding: data, as: UTF8.self)), url.scheme == "https",
        url.host == "login.microsoftonline.com", url.path == "/consumers/oauth2/v2.0/authorize",
        DispatchQueue.main.sync(execute: { NSWorkspace.shared.open(url) })
      else { throw VaultFailure.browser }
    case 3:
      let value = try vault.load()
      guard value.count <= limit else { throw VaultFailure.corrupt }
      value.copyBytes(to: output, count: value.count)
      return Int32(value.count)
    case 4, 5: try vault.save(data, rotate: op == 4)
    case 6: try vault.unlink()
    case 7:
      guard limit >= 36 else { throw VaultFailure.write }
      Data(UUID().uuidString.lowercased().utf8).copyBytes(to: output, count: 36)
      return 36
    default: throw VaultFailure.denied
    }
    return 0
  } catch let error as VaultFailure { return error.rawValue } catch {
    return VaultFailure.denied.rawValue
  }
}

struct IdentityReply: Sendable, Decodable {
  let profile: Profile?
  let error: String?
}
@MainActor enum Identity {
  static func run(_ op: String, _ receive: @escaping @MainActor @Sendable (IdentityReply) -> Void) {
    guard let root = launcherDataPath(), hsw_auth_begin() else {
      receive(IdentityReply(profile: nil, error: "busy"))
      return
    }
    Thread.detachNewThread {
      let ptr = hsw_auth(root, op)
      let reply = ptr.flatMap {
        try? JSONDecoder().decode(IdentityReply.self, from: Data(bytes: $0, count: strlen($0)))
      }
      if let ptr { hsw_free(ptr) }
      DispatchQueue.main.async {
        receive(reply ?? IdentityReply(profile: nil, error: "authStorage"))
      }
    }
  }
}

extension Identity {
  static func message(_ code: String) -> String {
    let messages = [
      "authRegistration":
        "Вход временно недоступен. Для лаунчера ещё не настроена регистрация Microsoft.",
      "authBrowser": "Не удалось открыть браузер или принять ответ. Повторите попытку.",
      "authCancel": "Вход отменён.",
      "authApproval": "Нет допуска приложения к игровым службам Minecraft.",
      "authNoGame": "Право на Minecraft: Java Edition не подтверждено.",
      "authNoProfile": "Создайте игровой профиль Minecraft: Java Edition.",
      "authRestricted": "Вход ограничен. Проверьте профиль Xbox и семейные настройки.",
      "authAgain": "Сеанс истёк или доступ отозван. Войдите снова.",
      "authKey": "Ключ этой привязки отсутствует на Mac. Войдите снова.",
      "authStorage": "Нет доступа к Связке ключей macOS. Повторите попытку.",
      "authWrite": "Не удалось сохранить данные привязки в Data.",
      "authCorrupt": "Данные привязки повреждены. Войдите снова.",
      "authTimeout": "Время ожидания истекло. Повторите попытку.",
      "authNetwork": "Не удалось подключиться. Проверьте сеть и повторите попытку.",
      "authMicrosoft": "Служба Microsoft недоступна. Повторите попытку.",
      "authXbox": "Службы Xbox недоступны. Повторите попытку.",
      "authMinecraft": "Службы Minecraft недоступны. Повторите попытку.",
      "busy": "Операция уже выполняется.",
    ]
    if ["authProfile", "authRights"].contains(code) { return tr(messages["authMinecraft"]!) }
    return messages[code].map { tr($0) } ?? UI.message(code)
  }
}
