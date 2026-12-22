use std::{
    fs, io,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

pub const LANGUAGES: [(&str, &str); 3] = [("ru", "Русский"), ("en", "English"), ("es", "Español")];
static CURRENT: AtomicUsize = AtomicUsize::new(0);

fn path() -> io::Result<PathBuf> {
    crate::assistant::settings_path()
        .map(|p| p.with_file_name("language.txt"))
        .ok_or_else(|| io::Error::other("Missing configuration directory"))
}

pub fn init() {
    if let Ok(code) = path().and_then(fs::read_to_string)
        && let Some(index) = LANGUAGES.iter().position(|(id, _)| *id == code.trim())
    {
        CURRENT.store(index, Ordering::Relaxed);
    }
}

pub fn set(index: usize) -> io::Result<()> {
    let file = path()?;
    fs::create_dir_all(file.parent().unwrap())?;
    fs::write(file, LANGUAGES[index].0)?;
    CURRENT.store(index, Ordering::Relaxed);
    Ok(())
}

pub fn current() -> usize {
    CURRENT.load(Ordering::Relaxed)
}

pub fn decimal(value: String) -> String {
    if current() == 1 {
        value
    } else {
        value.replace('.', ",")
    }
}

pub fn translate(key: &str) -> &str {
    localized(key, current())
}

fn localized(key: &str, index: usize) -> &str {
    let (en, es) = match key {
        "МБ" => ("MB", "MB"),
        "ГБ" => ("GB", "GB"),
        "Б" => ("B", "B"),
        "КБ" => ("KB", "KB"),
        "Введите корректный адрес HTTP или HTTPS" => (
            "Enter a valid HTTP or HTTPS address",
            "Introduce una dirección HTTP o HTTPS válida",
        ),
        "Введите адрес или поисковый запрос" => (
            "Enter an address or search query",
            "Introduce una dirección o una búsqueda",
        ),
        "Адрес или поиск DuckDuckGo" => (
            "Address or DuckDuckGo search",
            "Dirección o búsqueda en DuckDuckGo",
        ),
        "Новая вкладка" => ("New tab", "Nueva pestaña"),
        "Открыть в WebView2" => ("Open in WebView2", "Abrir en WebView2"),
        "Открыть в Servo" => ("Open in Servo", "Abrir en Servo"),
        "Не удалось запустить Servo." => {
            ("Could not start Servo.", "No se pudo iniciar Servo.")
        }
        "Не удалось запустить Servo или WebView2." => (
            "Could not start Servo or WebView2.",
            "No se pudo iniciar Servo ni WebView2.",
        ),
        "Резервный режим WebView2" => {
            ("WebView2 fallback mode", "Modo de respaldo WebView2")
        }
        "Буферы вкладки" => ("Tab buffers", "Búferes de la pestaña"),
        "RAM основного процесса страницы" => (
            "Main page process RAM",
            "RAM del proceso principal de la página",
        ),
        "Миниатюра пока недоступна" => {
            ("Preview unavailable", "Vista previa no disponible")
        }
        "Не удалось открыть страницу в WebView2." => (
            "Could not open the page in WebView2.",
            "No se pudo abrir la página en WebView2.",
        ),
        "Ассистент" => ("Assistant", "Asistente"),
        "ИИ-ассистент" => ("AI assistant", "Asistente de IA"),
        "Вкл." => ("On", "Sí"),
        "Выкл." => ("Off", "No"),
        "Запрос отменён." => ("Request cancelled.", "Solicitud cancelada."),
        "Не удалось сохранить режим ассистента." => (
            "Could not save the assistant setting.",
            "No se pudo guardar el ajuste del asistente.",
        ),
        "Страница закрылась с ошибкой. Обновите её или введите другой адрес." => {
            (
                "This page crashed. Reload it or enter another address.",
                "La página falló. Vuelve a cargarla o introduce otra dirección.",
            )
        }
        "Запуск Servo…" => ("Starting Servo…", "Iniciando Servo…"),
        "Скопировать" => ("Copy", "Copiar"),
        "Спросить ассистента" => ("Ask the assistant", "Preguntar al asistente"),
        "Поиск в DuckDuckGo" => ("Search DuckDuckGo", "Buscar en DuckDuckGo"),
        "Вопрос о выделении…" => {
            ("Ask about this selection…", "Pregunta sobre la selección…")
        }
        "Не удалось запустить локальный запрос." => (
            "Could not start the local request.",
            "No se pudo iniciar la solicitud local.",
        ),
        "Нет ответа от сервера." => {
            ("No response from the server.", "El servidor no respondió.")
        }
        "OpenAI-совместимый провайдер" => (
            "OpenAI-compatible provider",
            "Proveedor compatible con OpenAI",
        ),
        "Модель (2,48 ГБ) скачивается при первом запросе." => (
            "The model (2.48 GB) downloads on the first request.",
            "El modelo (2,48 GB) se descarga en la primera solicitud.",
        ),
        "Скачиваю модель и компоненты…" => (
            "Downloading model and components…",
            "Descargando modelo y componentes…",
        ),
        "Проверяю файлы модели…" => {
            ("Verifying model files…", "Verificando archivos del modelo…")
        }
        "Загружаю модель в память…" => (
            "Loading the model into memory…",
            "Cargando el modelo en memoria…",
        ),
        "Не удалось подготовить файлы модели." => (
            "Could not prepare model files.",
            "No se pudieron preparar los archivos del modelo.",
        ),
        "Контрольная сумма пакета модели не совпала." => (
            "Model package checksum mismatch.",
            "La suma de comprobación del paquete no coincide.",
        ),
        "Встроенная модель занята." => (
            "The built-in model is busy.",
            "El modelo integrado está ocupado.",
        ),
        "Модель не ответила вовремя." => (
            "The model did not respond in time.",
            "El modelo no respondió a tiempo.",
        ),
        "Готовлю ответ…" => ("Preparing an answer…", "Preparando la respuesta…"),
        "Спросить" => ("Ask", "Preguntar"),
        "Папка настроек недоступна." => (
            "Settings folder unavailable.",
            "Carpeta de configuración no disponible.",
        ),
        "Не удалось сохранить адрес и модель." => (
            "Could not save the address and model.",
            "No se pudieron guardar la dirección y el modelo.",
        ),
        "Спросить об этой странице…" => {
            ("Ask about this page…", "Pregunta sobre esta página…")
        }
        "Идентификатор модели" => ("Model ID", "ID del modelo"),
        "Необязательно, только на этот сеанс" => (
            "Optional, for this session only",
            "Opcional, solo para esta sesión",
        ),
        "Откройте веб-страницу, о которой хотите спросить." => {
            (
                "Open a web page to ask about it.",
                "Abre una página para preguntar sobre ella.",
            )
        }
        "Дождитесь загрузки страницы или обновите вкладку." => {
            (
                "Wait for the page to load or reload the tab.",
                "Espera a que cargue la página o recarga la pestaña.",
            )
        }
        "Сократите вопрос до 2000 символов." => (
            "Limit your question to 2,000 characters.",
            "Limita la pregunta a 2000 caracteres.",
        ),
        "Встроенная демо-страница" => {
            ("Built-in demo page", "Página de demostración")
        }
        "Не удалось получить видимый текст этой страницы." => {
            (
                "Could not get the visible text on this page.",
                "No se pudo obtener el texto visible de la página.",
            )
        }
        "Не удалось прочитать страницу." => {
            ("Could not read the page.", "No se pudo leer la página.")
        }
        "Страница не ответила на запрос текста." => (
            "The page did not respond to the text request.",
            "La página no respondió a la solicitud de texto.",
        ),
        "Страница сменилась." => ("The page changed.", "La página cambió."),
        "Локальный ассистент не завершил запрос." => (
            "The local assistant did not complete the request.",
            "El asistente local no completó la solicitud.",
        ),
        "Не удалось отправить запрос ассистенту." => (
            "Could not send the request to the assistant.",
            "No se pudo enviar la solicitud al asistente.",
        ),
        "Вернуться в чат" => ("Back to chat", "Volver al chat"),
        "Настройки" => ("Settings", "Configuración"),
        "Закрыть" => ("Close", "Cerrar"),
        "Адрес сервера" => ("Server address", "Dirección del servidor"),
        "Модель" => ("Model", "Modelo"),
        "API-ключ" => ("API key", "Clave de API"),
        "Ключ хранится до закрытия браузера." => (
            "The key is kept until the browser closes.",
            "La clave se conserva hasta cerrar el navegador.",
        ),
        "Сохранить" => ("Save", "Guardar"),
        "Отмена" => ("Cancel", "Cancelar"),
        "Очистить чат" => ("Clear chat", "Borrar chat"),
        "Спросите о содержании страницы." => (
            "Ask about the content of this page.",
            "Pregunta sobre el contenido de esta página.",
        ),
        "Укажите локальный HTTP-адрес, например http://127.0.0.1:1234 или http://localhost:1234/v1." => {
            (
                "Enter a local HTTP address, e.g. http://127.0.0.1:1234 or http://localhost:1234/v1.",
                "Introduce una dirección HTTP local, como http://127.0.0.1:1234 o http://localhost:1234/v1.",
            )
        }
        "Введите корректный идентификатор модели из LM Studio." => {
            (
                "Enter a valid LM Studio model ID.",
                "Introduce un ID de modelo válido de LM Studio.",
            )
        }
        "API-ключ должен содержать печатные символы без пробелов." => {
            (
                "Use printable characters without spaces for the API key.",
                "Usa caracteres imprimibles sin espacios en la clave de API.",
            )
        }
        "Введите вопрос." => ("Enter a question.", "Escribe una pregunta."),
        "Вопрос слишком длинный. Сократите его и отправьте снова." => {
            (
                "Shorten your question and try again.",
                "Acorta la pregunta y vuelve a intentarlo.",
            )
        }
        "Не удалось прочитать текст текущей страницы." => (
            "Could not read the current page text.",
            "No se pudo leer el texto de la página actual.",
        ),
        "Не удалось запустить соединение с сервером." => (
            "Could not start a server connection.",
            "No se pudo iniciar la conexión con el servidor.",
        ),
        "Модель не ответила вовремя. Проверьте LM Studio или сократите вопрос." => {
            (
                "The model timed out. Check LM Studio or shorten your question.",
                "El modelo tardó demasiado. Revisa LM Studio o acorta la pregunta.",
            )
        }
        "Не удалось подключиться. Проверьте адрес и запущен ли локальный сервер LM Studio." => {
            (
                "Connection failed. Check the address and make sure the local LM Studio server is running.",
                "Error de conexión. Revisa la dirección y comprueba que el servidor local de LM Studio esté activo.",
            )
        }
        "Не удалось получить HTTP-ответ от сервера." => (
            "Could not get an HTTP response from the server.",
            "No se recibió una respuesta HTTP del servidor.",
        ),
        "Некорректный API-ключ." => ("Invalid API key.", "Clave de API no válida."),
        "Сервер отклонил API-ключ. Проверьте его в настройках ассистента." => {
            (
                "The server rejected the API key. Check the assistant settings.",
                "El servidor rechazó la clave de API. Revisa los ajustes del asistente.",
            )
        }
        "Сервер не нашёл модель или API. Проверьте идентификатор модели и адрес LM Studio." => {
            (
                "Model or API not found. Check the model ID and LM Studio address.",
                "No se encontró el modelo o la API. Revisa el ID del modelo y la dirección de LM Studio.",
            )
        }
        "Локальный сервер занят. Попробуйте ещё раз." => (
            "Local server busy. Try again later.",
            "Servidor local ocupado. Inténtalo de nuevo más tarde.",
        ),
        "Проверьте сервер и загруженную модель." => (
            "Check the server and loaded model.",
            "Revisa el servidor y el modelo cargado.",
        ),
        "Ответ модели слишком большой или соединение было прервано." => {
            (
                "The response was too large or the connection was interrupted.",
                "La respuesta era demasiado grande o se interrumpió la conexión.",
            )
        }
        "Модель вернула неверный формат ответа." => (
            "Invalid model response format.",
            "Formato de respuesta del modelo no válido.",
        ),
        "Модель вернула пустой ответ." => (
            "The model returned an empty answer.",
            "El modelo devolvió una respuesta vacía.",
        ),
        "Ответ сокращён" => ("Answer shortened", "Respuesta abreviada"),
        "Ресурсы браузера" => ("Browser resources", "Recursos del navegador"),
        "GPU · пик по движкам" => ("GPU · busiest engine", "GPU · motor más activo"),
        "RAM процессов" => ("Process RAM", "RAM de procesos"),
        "RAM всего" => ("Total RAM", "RAM total"),
        "Буферы вкладок" => ("Tab buffers", "Búferes de pestañas"),
        "Язык" => ("Language", "Idioma"),
        "Очистить логи" => ("Clear logs", "Borrar registros"),
        "Ошибка очистки" => ("Could not clear logs", "Error al borrar registros"),
        "Ошибка сохранения" => {
            ("Could not save language", "Error al guardar el idioma")
        }
        "Эта страница" => ("This page", "Esta página"),
        "Сообщение от" => ("Message from", "Mensaje de"),
        "запрашивает доступ к" => ("requests access to", "solicita acceso a"),
        "Разрешить" => ("Allow", "Permitir"),
        "Блокировать" => ("Block", "Bloquear"),
        "Ищите из адресной строки и спрашивайте<br>локального ассистента об открытой странице." => {
            (
                "Search from the address bar and ask<br>the local assistant about the current page.",
                "Busca desde la barra de direcciones y pregunta<br>al asistente local sobre la página actual.",
            )
        }
        "Открыть ссылку в новой вкладке" => {
            ("Open Link in New View", "Abrir enlace en otra pestaña")
        }
        "Копировать ссылку" => ("Copy Link", "Copiar enlace"),
        "Открыть в новой вкладке" => {
            ("Open Image in New View", "Abrir imagen en otra pestaña")
        }
        "Копировать адрес изображения" => {
            ("Copy Image Link", "Copiar dirección de imagen")
        }
        "Вырезать" => ("Cut", "Cortar"),
        "Вставить" => ("Paste", "Pegar"),
        "Выделить всё" => ("Select All", "Seleccionar todo"),
        "Назад" => ("Back", "Atrás"),
        "Вперёд" => ("Forward", "Adelante"),
        "Обновить" => ("Reload", "Recargar"),
        "Журнал" => ("Log", "Registro"),
        "Не удалось запустить графическую подсистему Servo. Проверьте поддержку графики или обновите драйвер." => {
            (
                "Could not start Servo graphics. Check graphics support or update your driver.",
                "No se pudieron iniciar los gráficos de Servo. Revisa la compatibilidad gráfica o actualiza el controlador.",
            )
        }
        "Для сборки ANGLE нужны libEGL.dll и libGLESv2.dll рядом с Lumo.exe." => {
            (
                "The ANGLE build requires libEGL.dll and libGLESv2.dll next to Lumo.exe.",
                "La versión ANGLE requiere libEGL.dll y libGLESv2.dll junto a Lumo.exe.",
            )
        }
        "геолокации" => ("location", "la ubicación"),
        "уведомлениям" => ("notifications", "las notificaciones"),
        "push-уведомлениям" => ("push notifications", "las notificaciones push"),
        "MIDI" => ("MIDI", "MIDI"),
        "камере" => ("the camera", "la cámara"),
        "микрофону" => ("the microphone", "el micrófono"),
        "динамикам" => ("speakers", "los altavoces"),
        "данным устройства" => {
            ("device information", "la información del dispositivo")
        }
        "фоновой синхронизации" => {
            ("background sync", "la sincronización en segundo plano")
        }
        "постоянному хранилищу" => {
            ("persistent storage", "el almacenamiento persistente")
        }
        "управлению спящим режимом" => {
            ("screen wake lock", "el bloqueo de suspensión de pantalla")
        }
        "геймпаду" => ("the gamepad", "el mando"),
        _ => return key,
    };
    match index {
        1 => en,
        2 => es,
        _ => key,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn localized_controls() {
        for (index, expected) in ["Ассистент", "Assistant", "Asistente"]
            .into_iter()
            .enumerate()
        {
            assert_eq!(localized("Ассистент", index), expected);
        }
        for key in [
            "Очистить логи",
            "Спросить ассистента",
            "Новая вкладка",
            "Язык",
            "Адрес или поиск DuckDuckGo",
        ] {
            assert_ne!(localized(key, 1), key);
            assert_ne!(localized(key, 2), key);
        }
    }
}
