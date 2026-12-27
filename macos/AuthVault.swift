import CryptoKit
import Foundation
import Security

enum VaultFailure: Int32, Error {
  case missing = -1
  case key = -2
  case corrupt = -3
  case browser = -4
  case write = -5
  case denied = -6
}

struct AuthVault {
  let root: URL
  let service: String
  private var file: URL { root.appendingPathComponent("account.dat") }
  private var query: [String: Any] {
    [
      kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service,
      kSecAttrAccount as String: service, kSecAttrSynchronizable as String: false,
    ]
  }
  func key() throws -> Data? {
    var q = query
    q[kSecReturnData as String] = true
    q[kSecMatchLimit as String] = kSecMatchLimitOne
    var item: CFTypeRef?
    let status = SecItemCopyMatching(q as CFDictionary, &item)
    if status == errSecItemNotFound { return nil }
    guard status == errSecSuccess, let bytes = item as? Data, bytes.count == 32 else {
      throw VaultFailure.denied
    }
    return bytes
  }
  private func replace(_ data: Data, exists: Bool) throws {
    let value = [kSecValueData as String: data]
    let status =
      exists
      ? SecItemUpdate(query as CFDictionary, value as CFDictionary)
      : SecItemAdd(query.merging(value) { _, new in new } as CFDictionary, nil)
    guard status == errSecSuccess else { throw VaultFailure.denied }
  }
  private struct Record: Codable {
    let generation: Data
    let ciphertext: Data
    init(_ data: Data, _ key: Data, _ context: String) throws {
      generation = Data(SHA256.hash(data: key))
      guard
        let result = try AES.GCM.seal(
          data, using: SymmetricKey(data: key),
          authenticating: Data(context.utf8)
        ).combined
      else { throw VaultFailure.write }
      ciphertext = result
    }
    func open(_ key: Data, _ context: String) throws -> Data {
      guard let box = try? AES.GCM.SealedBox(combined: ciphertext),
        let plain = try? AES.GCM.open(
          box, using: SymmetricKey(data: key),
          authenticating: Data(context.utf8))
      else { throw VaultFailure.corrupt }
      return plain
    }
  }
  private func validate() throws {
    guard root.isFileURL,
      (try? root.resourceValues(forKeys: [.isSymbolicLinkKey]).isSymbolicLink) != true,
      (try? file.resourceValues(forKeys: [.isSymbolicLinkKey]).isSymbolicLink) != true
    else { throw VaultFailure.write }
  }
  private func records() throws -> [Record] {
    try validate()
    guard FileManager.default.fileExists(atPath: file.path) else { throw VaultFailure.missing }
    let props = try file.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey])
    guard props.isRegularFile == true, let n = props.fileSize, n <= 262144,
      let rows = try? JSONDecoder().decode([Record].self, from: Data(contentsOf: file)),
      (1...2).contains(rows.count)
    else { throw VaultFailure.corrupt }
    return rows
  }
  private func write(_ rows: [Record]) throws {
    do {
      try validate()
      try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
      let data = try JSONEncoder().encode(rows)
      try data.write(to: file, options: .atomic)
      let handle = try FileHandle(forWritingTo: file)
      defer { try? handle.close() }
      try handle.synchronize()
    } catch { throw VaultFailure.write }
  }
  private func current(_ rows: [Record], _ key: Data) -> Record? {
    let id = Data(SHA256.hash(data: key))
    return rows.first { $0.generation == id }
  }
  func load() throws -> Data {
    let rows = try records()
    guard let key = try key(), let row = current(rows, key) else { throw VaultFailure.key }
    let data = try row.open(key, service)
    if rows.count > 1 { try? write([row]) }
    return data
  }
  func save(_ data: Data, rotate: Bool) throws {
    try validate()
    let existing = try key()
    let rows: [Record]
    do { rows = try records() } catch VaultFailure.missing { rows = [] } catch VaultFailure.corrupt
      where rotate
    { rows = [] }
    if !rotate {
      guard let k = existing, let active = current(rows, k) else { throw VaultFailure.key }
      _ = try active.open(k, service)
      try write([Record(data, k, service)])
      return
    }
    let key = SymmetricKey(size: .bits256).withUnsafeBytes { Data($0) }
    let next = try Record(data, key, service)
    // Only the matching record can be used after interruption on either side of SecItemUpdate.
    let prior = existing.flatMap { current(rows, $0) } ?? rows.first
    try write([next] + (prior.map { [$0] } ?? []))
    do { try replace(key, exists: existing != nil) } catch {
      if rows.isEmpty { try? FileManager.default.removeItem(at: file) } else { try? write(rows) }
      throw error
    }
    if prior != nil { try? write([next]) }
  }
  func unlink() throws {
    try validate()
    do {
      let rows = try records()
      if let k = try key(), let owned = current(rows, k) {
        _ = try owned.open(k, service)
        guard SecItemDelete(query as CFDictionary) == errSecSuccess else {
          throw VaultFailure.denied
        }
      }
    } catch VaultFailure.missing { return } catch VaultFailure.corrupt
    { /* An unauthenticated record cannot claim a key. */  }
    do { try FileManager.default.removeItem(at: file) } catch { throw VaultFailure.write }
  }
}
