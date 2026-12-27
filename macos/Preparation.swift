import AppKit

// C borrows the callback's stage string only for this call.
private func receiveStage(_ raw: UnsafePointer<CChar>?, _ percent: Int32) {
    guard let raw else { return }
    let stage = String(cString: raw)
    DispatchQueue.main.async {
        (NSApp.delegate as? Launcher)?.progress(stage, Int(percent))
    }
}

@MainActor
enum Preparation {
    static func start(_ mode: Int32) -> Bool {
        guard let root = Bundle.main.resourceURL?.appendingPathComponent("Data").path,
              hsw_begin() else { return false }
        Thread.detachNewThread {
            let reply = root.withCString { path in
                return hsw_prepare(path, mode, receiveStage)
            }
            let result = reply.map { String(cString: $0) } ?? "io"
            if let reply { hsw_free(reply) }
            DispatchQueue.main.async {
                (NSApp.delegate as? Launcher)?.finished(result)
            }
        }
        return true
    }

    static func text(_ stage: String) -> (String, String) {
        let parts = stage.components(separatedBy: "|")
        switch parts[0] {
        case "starting": return (tr("Запуск Minecraft"),tr("Проверяем локальный комплект"))
        case "launchCheck": return (tr("Проверка игры"),tr("Проверяем локальный комплект"))
        case "spawn": return (tr("Ошибка запуска"),tr("Не удалось создать процесс Java."))
        case "wait": return (tr("Ошибка запуска"),tr("Не удалось получить результат работы игры."))
        case "gameFiles": return (tr("Ошибка запуска"),tr("Комплект неполон или повреждён. Повторите обновление."))
        case "changed": return (tr("Ошибка запуска"),tr("Условия запуска изменились. Нажмите «Обновить»."))
        case "javaMismatch": return (tr("Ошибка запуска"),tr("Версия Java несовместима с игрой."))
        case "memory": return (tr("Ошибка запуска"),tr("Проверьте объём памяти в настройках."))
        case "account": return (tr("Ошибка запуска"),tr("Выберите профиль игрока."))
        case "corrupt","read","javaPath","javaExec","javaArch","javaVersion","arguments","duplicate","sensitive","length":
            return (tr("Ошибка запуска"),UI.message(parts[0]))
        case "hswCheck": return (tr("Проверка версии HsW"),tr("Проверяем локальный комплект"))
        case "dependencies": return (tr("Проверка зависимостей"),tr("Подбираем совместимые версии"))
        case "modCheck": return (tr("Проверка модов"),tr("Проверяем JAR и требования модов"))
        case "mojang": return (tr("Получение сведений о версиях"),tr("Проверяем версию Minecraft и индекс ресурсов"))
        case "fabricMeta": return (tr("Проверка Fabric Loader"),tr("Подбираем совместимый профиль"))
        case "azul": return (tr("Проверка Java"),tr("Проверяем требования к среде выполнения"))
        case "javaGet": return (tr("Загрузка Java"),tr("Получаем архив Azul Zulu"))
        case "unpack": return (tr("Установка Java"),tr("Распаковываем и проверяем среду выполнения"))
        case "javaInstall": return (tr("Установка Java"),tr("Подготавливаем файлы Java"))
        case "client": return (tr("Загрузка Minecraft"),tr("Получаем клиент и метаданные"))
        case "libraries": return (tr("Загрузка библиотек"),tr("Проверяем файлы библиотек"))
        case "assets": return (tr("Загрузка игровых ресурсов"),tr("Получаем недостающие объекты"))
        case "fabric": return (tr("Установка Fabric Loader"),tr("Проверяем загрузчик и его библиотеки"))
        case "updates": return (tr("Проверка обновлений"),tr("Сравниваем состав комплектов"))
        case "check": return (tr("Проверка файлов"),tr("Проверяем размеры и контрольные суммы"))
        case "download": return (tr("Загрузка файлов"),tr("Получаем файлы по сети"))
        case "copy": return (tr("Загрузка файлов"),tr("Копируем файлы из локального комплекта"))
        case "install": return (tr("Завершение установки"),tr("Применяем проверенные изменения"))
        case "recover": return (tr("Восстановление файлов"),tr("Проверяем незавершённую установку"))
        case "play": return (tr("Подготовка завершена"),tr("Играть"))

        default: break
        }
        let error = tr("Ошибка подготовки")
        switch parts[0] {
        case "components": return (error,tr("Добавьте b173.jar, fabric-api.jar и их файлы .sha256 в Data/Components."))
        case "modJar": return (error,tr("Повреждён JAR или описание мода."))
        case "modId": return (error,tr("Не совпадают или повторяются идентификаторы модов."))
        case "modMissing": return (error,tr("Не удалось определить обязательную зависимость мода."))
        case "modConflict": return (error,tr("Требования модов несовместимы."))
        case "runtime": return (error,tr("Не удалось проверить установленную Java."))
        case "manualJava": return (error,tr("Проверьте путь и версию Java в настройках."))
        case "azulMissing": return (error,tr("Совместимая Java отсутствует у Azul."))
        case "archive": return (error,tr("Архив Java повреждён или содержит недопустимые записи."))
        case "metadata","json","metadataSize": return (error,tr("Источник вернул неполное или неверное описание."))
        case "rules": return (error,tr("Неизвестные правила выбора библиотек."))
        case "dependency": return (error,tr("Не удалось подобрать совместимые версии компонентов."))
        case "dns": return (error,tr("Не удалось определить адрес сервера."))
        case "connect": return (error,tr("Не удалось подключиться к серверу."))
        case "offline": return (error,tr("Сеть недоступна."))
        case "tls": return (error,tr("Ошибка защищённого соединения."))
        case "timeout": return (error,tr("Сервер не ответил вовремя."))
        case "interrupted": return (error,tr("Соединение прервано. Повтори попытку."))
        case "size": return (error,tr("Размер файла не совпал."))
        case "diskFull": return (error,tr("Недостаточно места на диске."))
        case "redirect": return (error,tr("Недопустимое перенаправление."))
        case "scheme": return (error,tr("Недопустимый адрес загрузки."))
        case "transport": return (error,tr("Не удалось получить файл."))
        case "http": return (error,tr("Ошибка сервера HTTP") + " " + (parts.last ?? ""))
        case "unsafe": return (error,tr("Недопустимый путь или ссылка в папке Data."))
        case "conflict": return (error,tr("Конфликт с файлом") + " — " + (parts.last ?? ""))
        case "manifest": return (error,tr("Проверьте manifest.json. Неизвестные файлы сохранены."))
        case "journal": return (error,tr("Проверьте план в temp. Автоматическое восстановление остановлено."))
        case "checksum": return (error,tr("Контрольная сумма не совпала. Повторите проверку."))

        case "space" where parts.count == 3:
            return (error,String(format: tr("Нужно %lld МиБ, доступно %lld МиБ."),
                                 ((Int64(parts[1]) ?? 0) + 1048575) / 1048576,
                                 (Int64(parts[2]) ?? 0) / 1048576))
        default: return (error,tr("Проверьте доступ к файлам и свободное место на диске."))
        }
    }
}
