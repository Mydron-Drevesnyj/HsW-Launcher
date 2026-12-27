import Foundation

// Russian source strings also serve as fallback for missing translations.
@MainActor enum UI {
    static var language = "ru" {
        didSet {
            guard oldValue != language else { return }
            translations = Bundle.main.url(forResource: language, withExtension: "json")
                .flatMap { try? Data(contentsOf: $0) }
                .flatMap { try? JSONDecoder().decode([String:String].self, from: $0) } ?? [:]
        }
    }
    static var translations: [String:String] = [:]
    static func message(_ code: String, limit: Int? = nil) -> String {
        let errors = [
            "read":"Не удалось прочитать настройки. Проверьте права доступа.",
            "corrupt":"Файл settings.json повреждён. Загружены исходные значения. Нажмите ОК для восстановления файла.",
            "write":"Не удалось сохранить настройки. Проверьте доступ к папке Data и свободное место.",
            "folder":"Не удалось открыть папку Minecraft. Проверьте права доступа.",
            "javaMismatch":"Версия Java несовместима с игрой.",
            "javaPath":"Выберите файл bin/java или пакет JDK.",
            "javaExec":"Нет доступа на чтение или выполнение Java.",
            "javaArch":"Выберите исполняемый файл Java для macOS ARM64.",
            "javaVersion":"Не удалось определить версию Java. Проверьте комплект JDK.",
            "memory":"Введите целое число от 512 до %d МБ.",
            "length":"Допустимо не более 255 символов.",
            "duplicate":"Память задаётся выше. Удалите второй параметр -Xmx.",
            "sensitive":"Удалите данные авторизации из параметров JVM.",
            "arguments":"Проверьте ключи JVM и парные кавычки."
        ]
        let text = tr(errors[code] ?? "Ошибка подключения к ядру Rust")
        return text.replacingOccurrences(of: "%d", with: String(limit ?? 0))
    }
}
@MainActor func tr(_ key: String) -> String { UI.translations[key] ?? key }
