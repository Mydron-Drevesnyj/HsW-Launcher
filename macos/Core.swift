import Foundation

// Transport only. Defaults, limits, persistence and validation belong to Rust.
struct Settings: Codable {
    enum Theme: String, Codable, CaseIterable { case auto, light, dark }
    var auto_launch: Bool
    var theme: Theme
    var language, java_mode: String
    var java_path: String?
    var memory_mb: UInt64
    var jvm_arguments: String
}

struct Profile: Decodable, Sendable {
    let kind, nickname, uuid: String
    let ready: Bool
}

struct ServerStatus: Decodable {
    let online: Bool
    let players, capacity: Int
    @MainActor var text: String {
        let label = tr(online ? "Сервер доступен" : "Сервер недоступен")
        let word: String
        if UI.language == "en" { word = capacity == 1 ? "player" : "players" }
        else {
            // «из» governs the genitive, including «из 64 игроков».
            word = capacity % 10 == 1 && capacity % 100 != 11 ? "игрока" : "игроков"
        }
        return "\(label) · \(players) \(tr("из")) \(capacity) \(word)"
    }
}

struct Reply: Decodable {
    var server: ServerStatus?
    var runtime, provider: String?
    var settings: Settings?
    var ticks: [Int]?
    var limit: Int?
    var position: Double?
    var preview, version, folder, error: String?
}

private struct Request: Encodable {
    let op, root: String
    let physical_mb: UInt64
    let settings: Settings?
    let memory: String?
    let slider: Double?
}

func core(_ op: String, _ draft: Settings? = nil, memory: String? = nil, slider: Double? = nil) -> Reply {
    guard let root = Bundle.main.resourceURL?.appendingPathComponent("Data") else { return Reply(error: "read") }
    let request = Request(op: op, root: root.path, physical_mb: ProcessInfo.processInfo.physicalMemory / 1048576,
                          settings: draft, memory: memory, slider: slider)
    guard let data = try? JSONEncoder().encode(request),
          let pointer = String(decoding: data, as: UTF8.self).withCString({ hsw_settings($0) })
    else { return Reply(error: "request") }
    defer { hsw_free(pointer) }
    let response = Data(bytes: pointer, count: strlen(pointer))
    return (try? JSONDecoder().decode(Reply.self, from: response)) ?? Reply(error: "request")
}
func launcherDataPath() -> String? { Bundle.main.resourceURL?.appendingPathComponent("Data").path }
