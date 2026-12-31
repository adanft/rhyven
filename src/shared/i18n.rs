//! Pure interface language selection and static translations for Rhyven.
//!
//! Keeps every user-facing string translation in one dependency-free owner with zero mutable
//! globals and zero runtime allocation for static labels. English returns the original wording
//! verbatim so default behavior and existing tests stay exact.

/// Supported interface languages selectable in `rhyven.toml` (`[appearance].language`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(crate) enum Language {
    #[default]
    En,
    Es,
}

impl Language {
    #[cfg(test)]
    pub(crate) const ALL: [Self; 2] = [Self::En, Self::Es];

    /// Canonical code persisted in `rhyven.toml`.
    pub(crate) const fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Es => "es",
        }
    }

    /// Native display name shown in the language selector.
    pub(crate) const fn display_name(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::Es => "Español",
        }
    }

    /// Parses a language code from `rhyven.toml` (case-insensitive).
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "en" => Some(Self::En),
            "es" => Some(Self::Es),
            _ => None,
        }
    }
}

/// Translates a static English UI string into `lang`.
///
/// Unknown strings pass through unchanged so external data (device names, SSIDs, app names,
/// authority messages) is never mangled or dropped.
pub(crate) fn tr(lang: Language, text: &'static str) -> &'static str {
    if matches!(lang, Language::En) {
        return text;
    }
    tr_str(lang, text).unwrap_or(text)
}

/// Says that something else decides before what was chosen, for one type or for all.
pub(crate) fn format_shadowed(lang: Language, by: &str, kind: Option<&str>) -> String {
    match (lang, kind) {
        (Language::En, Some(kind)) => format!("{by} comes first for {kind}"),
        (Language::En, None) => format!("{by} comes first"),
        (Language::Es, Some(kind)) => format!("{by} va antes en {kind}"),
        (Language::Es, None) => format!("{by} va antes"),
    }
}

/// Translates a runtime-owned English UI string into `lang`, returning `None` if no translation
/// applies (preserving dynamic names like SSIDs, devices, or usernames verbatim).
pub(crate) fn tr_str(lang: Language, text: &str) -> Option<&'static str> {
    if matches!(lang, Language::En) {
        return None;
    }
    Some(match text {
        // Shared pills & common actions
        "Please wait…" => "Espera…",
        "Cancel" => "Cancelar",
        "Close" => "Cerrar",
        "Confirm" => "Confirmar",
        "Done" => "Listo",
        "Send" => "Enviar",
        "Reset" => "Restablecer",
        "Search..." => "Buscar...",
        "Password" => "Contraseña",
        "Username" => "Usuario",
        "Checking…" => "Comprobando…",

        // Settings panel
        "Settings" => "Configuración",
        "General" => "General",
        "Bar" => "Barra",
        "Modules" => "Módulos",
        "Session" => "Sesión",
        "Apps" => "Aplicaciones",
        "Web browser" => "Navegador web",
        "Mail" => "Correo",
        "Images" => "Imágenes",
        "Videos" => "Videos",
        "Music" => "Música",
        "PDF documents" => "Documentos PDF",
        "Text files" => "Archivos de texto",
        "Folders" => "Carpetas",
        "Terminal" => "Terminal",
        "Not chosen" => "Sin elegir",
        "No installed application opens this." => "Ninguna aplicación instalada abre esto.",
        "Language" => "Idioma",
        "Interface language" => "Idioma de la interfaz",
        "Applies live across Rhyven" => "Se aplica en vivo en todo Rhyven",
        "Typography" => "Tipografía",
        "Font family" => "Familia tipográfica",
        "System default" => "Predeterminada del sistema",
        "Search fonts..." => "Buscar fuentes...",
        "No matching fonts" => "No se encontraron fuentes",
        "Default" => "Predet.",
        "Appearance" => "Apariencia",
        "Bar background" => "Fondo de la barra",
        "Solid bar behind module groups" => "Barra sólida detrás de los módulos",
        "Floating islands over wallpaper" => "Islas flotantes sobre el fondo",
        "Corner radius" => "Redondeo",
        "Capsule" => "Cápsula",
        "Outer margin" => "Margen exterior",
        "Inner padding" => "Relleno interior",
        "Spacing" => "Espaciado",
        "Top" => "Arriba",
        "Bottom" => "Abajo",
        "Left" => "Izquierda",
        "Right" => "Derecha",
        "Center" => "Centro",
        "Hidden" => "Ocultos",
        "Between groups" => "Entre grupos",
        "Between modules" => "Entre módulos",
        "Icon & text" => "Ícono y texto",
        "Group padding" => "Relleno de grupo",
        "Workspace pills" => "Espacios de trabajo",
        "Auto groups" => "Auto grupos",
        "Default bg" => "Fondo base",
        "No modules here. Add one from Hidden or move from another lane." => {
            "Sin módulos aquí. Añade uno desde Ocultos o muévelo de otro carril."
        }
        "All bar modules are currently visible." => "Todos los módulos de la barra están visibles.",
        "No background" => "Sin fondo",
        "Own island" => "Isla propia",
        "Grouped" => "Agrupado",
        "Separate" => "Separado",
        "Join" => "Unir",
        "Joined" => "Unido",
        "Bg" => "Fondo",
        "No bg" => "Sin fondo",
        "Workspaces" => "Espacios de trabajo",
        "Window title" => "Título de ventana",
        "Media" => "Multimedia",
        "Compact" => "Compacto",
        "Full" => "Completo",
        "Processor" => "Procesador",
        "Memory" => "Memoria",
        "Temperature" => "Temperatura",
        "System tray" => "Bandeja del sistema",
        "Control center" => "Centro de control",
        "Clock" => "Reloj",
        "Power profile" => "Perfil de energía",
        "Network speed" => "Velocidad de red",
        "Output audio" => "Audio de salida",
        "Microphone" => "Micrófono",
        "Brightness" => "Brillo",
        "Battery" => "Batería",
        "Notifications" => "Notificaciones",
        "Date" => "Fecha",
        "Lock screen" => "Pantalla de bloqueo",
        "Lock before suspend" => "Bloquear antes de suspender",
        "Locks the screen before the system sleeps" => {
            "Bloquea la pantalla antes de suspender el sistema"
        }
        "Auto-lock when idle" => "Bloqueo por inactividad",
        "Idle timeout" => "Tiempo de inactividad",

        // Control Center
        "Home" => "Inicio",
        "Sound" => "Sonido",
        "Ethernet unavailable" => "Ethernet no disponible",
        "No wired network adapter was detected." => "No se detectó ningún adaptador cableado.",
        "Wi-Fi unavailable" => "Wi-Fi no disponible",
        "No wireless network adapter was detected." => {
            "No se detectó ningún adaptador inalámbrico."
        }
        "Bluetooth unavailable" => "Bluetooth no disponible",
        "No Bluetooth adapter was detected." => "No se detectó ningún adaptador Bluetooth.",
        "Microphone unavailable" => "Micrófono no disponible",
        "No audio input device was detected." => "No se detectó ningún dispositivo de entrada.",
        "Sound unavailable" => "Sonido no disponible",
        "No audio output device was detected." => "No se detectó ningún dispositivo de salida.",
        "Notifications unavailable" => "Notificaciones no disponibles",
        "Do Not Disturb" => "No molestar",
        "1 notification" => "1 notificación",
        "notifications" => "notificaciones",
        "The notification service is not running." => {
            "El servicio de notificaciones no está en ejecución."
        }
        "Discoverable" => "Visible",
        "Visible to nearby devices" => "Visible para dispositivos cercanos",
        "Hidden from nearby devices" => "Oculto para dispositivos cercanos",
        "Wi-Fi is off" => "Wi-Fi apagado",
        "Bluetooth is off" => "Bluetooth apagado",
        "Ethernet is off" => "Ethernet apagado",
        "No cable connected" => "Sin cable conectado",
        "Logged in" => "Sesión iniciada",
        "Nothing to control here" => "Nada que controlar aquí",
        "Volume" => "Volumen",
        "Output" => "Salida",
        "Input" => "Entrada",
        "Muted" => "Silenciado",
        "Enabled" => "Activado",
        "Disabled" => "Desactivado",
        "Off" => "Apagado",
        "On" => "Encendido",
        "Visible" => "Visible",
        "Connected" => "Conectado",
        "Not connected" => "Sin conexión",
        "Connecting" => "Conectando",
        "Unavailable" => "No disponible",
        "Cable unplugged" => "Sin cable",
        "Cable in" => "Cable conectado",
        "No cable" => "Sin cable",
        "Wired connection" => "Conexión por cable",
        "Wired profile" => "Perfil cableado",
        "Active" => "Activo",
        "Use" => "Usar",
        "Enable" => "Activar",
        "Disable" => "Desactivar",
        "Connect" => "Conectar",
        "Disconnect" => "Desconectar",
        "Pair" => "Emparejar",
        "Forget" => "Olvidar",
        "Available" => "Disponible",
        "Paired · Disconnected" => "Emparejado · Desconectado",
        "Active output" => "Salida activa",
        "Active input" => "Entrada activa",
        "Wi-Fi info" => "Info de Wi-Fi",
        "Known networks" => "Redes conocidas",
        "Available networks" => "Redes disponibles",
        "Ethernet info" => "Info de Ethernet",
        "Connection profiles" => "Perfiles de conexión",
        "Bluetooth info" => "Info de Bluetooth",
        "Known devices" => "Dispositivos conocidos",
        "Available devices" => "Dispositivos disponibles",
        "Output volume" => "Volumen de salida",
        "Output devices" => "Dispositivos de salida",
        "Application Volumes" => "Volumen por aplicación",
        "No application audio" => "Sin audio de aplicaciones",
        "No application playback streams are currently available." => {
            "No hay aplicaciones reproduciendo audio ahora."
        }
        "No output device selected" => "Sin dispositivo de salida",
        "Connect an output device to select it here" => {
            "Conecta un dispositivo de salida para seleccionarlo aquí"
        }
        "Input volume" => "Volumen de entrada",
        "Input devices" => "Dispositivos de entrada",
        "No input device selected" => "Sin dispositivo de entrada",
        "The active microphone is already selected" => "El micrófono activo ya está seleccionado",
        "Connect to Wi-Fi" => "Conectar a Wi-Fi",
        "Wrong password. Check it and try again." => {
            "Contraseña incorrecta. Revísala e inténtalo de nuevo."
        }
        "That network did not answer. It may be out of range." => {
            "Esa red no respondió. Puede estar fuera de alcance."
        }
        "Could not connect. The network did not say why." => {
            "No se pudo conectar. La red no indicó el motivo."
        }
        "No answer yet. Try again, or close this." => {
            "Sin respuesta aún. Inténtalo de nuevo o cierra esto."
        }

        // Launcher, Theme Selector, Wallpaper, Screenshot, Power Menu
        "No Applications" => "Sin aplicaciones",
        "Launcher" => "Lanzador",
        "No Themes" => "Sin temas",
        "Theme selector" => "Selector de temas",
        "Loading wallpapers..." => "Cargando fondos...",
        "No Wallpapers" => "Sin fondos",
        "Too large" => "Demasiado grande",
        "Wallpaper" => "Fondo de pantalla",
        "All" => "Todo",
        "Monitor" => "Monitor",
        "Window" => "Ventana",
        "Area" => "Área",
        "Timer" => "Temporizador",
        "Cursor" => "Cursor",
        "Screenshot captured" => "Captura guardada",
        "Cancelled" => "Cancelado",
        "No screenshot was captured" => "No se realizó ninguna captura",
        "Failed" => "Error",
        "Power menu" => "Menú de energía",

        // Notifications
        "No Notifications" => "Sin notificaciones",
        "Open" => "Abrir",
        "Show in Files" => "Mostrar en archivos",
        "Back" => "Volver",
        "This item has no menu" => "Este elemento no tiene menú",

        // Bluetooth pairing
        "Reject" => "Rechazar",
        "Does this code match?" => "¿Coincide este código?",
        "Type this code on the device" => "Escribe este código en el dispositivo",
        "Type this PIN on the device" => "Escribe este PIN en el dispositivo",
        "Enter the code shown on the device" => "Introduce el código mostrado en el dispositivo",
        "Enter the device's PIN" => "Introduce el PIN del dispositivo",
        "Pair with this device?" => "¿Emparejar con este dispositivo?",
        "Allow another service?" => "¿Permitir otro servicio?",
        "Allow" => "Permitir",
        "Unknown device" => "Dispositivo desconocido",

        // Lockscreen & Polkit authentication
        "Caps Lock is on" => "Bloq Mayús activado",
        "Wrong password" => "Contraseña incorrecta",
        "Authentication" => "Autenticación",
        "Authenticate" => "Autenticar",
        "Authentication failed" => "Error de autenticación",
        "Authentication is unavailable" => "Autenticación no disponible",
        "Authentication service event limit reached. This request cannot continue." => {
            "Se alcanzó el límite de eventos del servicio de autenticación. Esta solicitud no puede continuar."
        }
        "Waiting for authentication…" => "Esperando autenticación…",
        "Checking response…" => "Comprobando respuesta…",
        "Cancelling authentication…" => "Cancelando autenticación…",
        "Request ended. Close this dialog and retry the operation." => {
            "Solicitud finalizada. Cierra este diálogo e inténtalo de nuevo."
        }
        "Policy" => "Política",
        "Policy vendor" => "Proveedor de política",

        // File manager
        "Files" => "Archivos",
        "Name" => "Nombre",
        "Size" => "Tamaño",
        "Modified" => "Modificado",
        "item" => "elemento",
        "items" => "elementos",
        "Loading..." => "Cargando...",
        "This folder is empty" => "Esta carpeta está vacía",
        "This folder cannot be opened" => "No se puede abrir esta carpeta",
        "Nothing matches" => "No hay coincidencias",
        "You do not have permission to open this folder" => {
            "No tienes permiso para abrir esta carpeta"
        }
        "This folder does not exist" => "Esta carpeta no existe",
        "This is not a folder" => "Esto no es una carpeta",
        "No application is set to open this kind of file" => {
            "Ninguna aplicación está configurada para abrir este tipo de archivo"
        }
        "Cut" => "Cortar",
        "Copy" => "Copiar",
        "Paste" => "Pegar",
        "Rename" => "Renombrar",
        "Move to Trash" => "Mover a la papelera",
        "New Folder" => "Nueva carpeta",
        "Trash" => "Papelera",
        "The trash is empty" => "La papelera está vacía",
        "Restore" => "Restaurar",
        "Empty Trash" => "Vaciar papelera",
        "Empty the trash?" => "¿Vaciar la papelera?",
        "Deleted for good. This cannot be undone." => {
            "Se borra para siempre. No se puede deshacer."
        }
        "The trash is still being emptied" => "Todavía se está vaciando la papelera",
        "What has not been deleted yet stays in the trash." => {
            "Lo que aún no se ha borrado se queda en la papelera."
        }
        "Nothing says where it was" => "No se sabe dónde estaba",
        "Something is still using it" => "Algo todavía lo está usando",
        "You do not have permission to do this" => "No tienes permiso para hacer esto",
        "Places" => "Lugares",
        "Devices" => "Dispositivos",
        "Merge" => "Juntar",
        "There is a folder with this name" => "Ya hay una carpeta con ese nombre",
        "Merging adds what is new and asks about each file both have." => {
            "Al juntarlas se añade lo nuevo y se pregunta por lo repetido."
        }
        "Path" => "Ruta",
        "Extract Here" => "Extraer aquí",
        "Compress" => "Comprimir",
        "Archive" => "Archivo",
        "It is protected with a password" => "Está protegido con contraseña",
        "This is not an archive, or it is damaged" => "No es un archivo comprimido, o está dañado",
        "There is nothing in it" => "No contiene nada",
        "bsdtar, from libarchive, is not installed" => {
            "Falta instalar bsdtar, del paquete libarchive"
        }
        "Properties" => "Propiedades",
        "Kind" => "Tipo",
        "Location" => "Ubicación",
        "Created" => "Creado",
        "Folder" => "Carpeta",
        "Owner" => "Dueño",
        "Group" => "Grupo",
        "Others" => "Otros",
        "Read" => "Leer",
        "Write" => "Escribir",
        "Execute" => "Ejecutar",
        "Enter" => "Entrar",
        "Sort by Name" => "Ordenar por nombre",
        "Sort by Size" => "Ordenar por tamaño",
        "Sort by Date" => "Ordenar por fecha",
        "Open Terminal Here" => "Abrir terminal aquí",
        "No terminal was found" => "No se encontró ninguna terminal",
        "Only files on this computer can be pasted" => {
            "Solo se pueden pegar archivos de este equipo"
        }
        "Select All" => "Seleccionar todo",
        "Undo" => "Deshacer",
        "Create" => "Crear",
        "Skip" => "Omitir",
        "Too many files to open at once" => "Demasiados archivos para abrir a la vez",
        "Replace" => "Reemplazar",
        "Keep Both" => "Guardar ambos",
        "Stop and Close" => "Detener y cerrar",
        "Keep Working" => "Seguir",
        "selected" => "seleccionados",
        "Working…" => "Trabajando…",
        "This name is already taken" => "Ya existe algo con ese nombre",
        "This name cannot be used" => "Ese nombre no se puede usar",
        "Replacing it moves the one already there to the trash." => {
            "Al reemplazarlo, el que ya está va a la papelera."
        }
        "Do this for all of them" => "Hacer lo mismo con todos",
        "Files are still being copied or moved" => "Todavía se están copiando o moviendo archivos",
        "What is unfinished is discarded. Nothing is lost." => {
            "Lo que quede a medias se descarta. No se pierde nada."
        }
        "You do not have permission to change this" => "No tienes permiso para cambiarlo",
        "It is no longer there" => "Ya no está",
        "There is not enough space" => "No hay espacio suficiente",
        "This disk cannot be written to" => "No se puede escribir en este disco",
        "The folder is no longer empty" => "La carpeta ya no está vacía",
        "A folder cannot go inside itself" => "Una carpeta no puede ir dentro de sí misma",
        "There is no trash here, so nothing was removed" => {
            "Aquí no hay papelera, así que no se quitó nada"
        }
        "This is not a file that can be copied" => "No es un archivo que se pueda copiar",
        "It changed meanwhile, so the original was kept" => {
            "Cambió mientras tanto, así que se conservó el original"
        }
        "No preview for this file" => "Este archivo no tiene vista previa",
        _ => return None,
    })
}

/// Translates a potentially dynamic Control Center text (e.g. `"Connected · 82%"`,
/// `"85% · Paired · Disconnected"`, `"2 connected"`, `"Enter password for Home"`,
/// `"Account for Campus"`, `"up 0 days, 3 hours, 12 minutes"`).
pub(crate) fn translate_control_text(lang: Language, text: &str) -> String {
    if matches!(lang, Language::En) {
        return text.to_owned();
    }
    if text == "Hidden" {
        return "Oculto".to_owned();
    }
    if let Some(exact) = tr_str(lang, text) {
        return exact.to_owned();
    }
    if let Some((prefix, suffix)) = text.split_once(" · ") {
        if prefix == "Connected" {
            return format!("Conectado · {suffix}");
        }
        if let Some(translated) = tr_str(lang, suffix) {
            return format!("{prefix} · {translated}");
        }
    }
    if let Some(count) = text.strip_suffix(" connected")
        && !count.is_empty()
        && count.chars().all(|ch| ch.is_ascii_digit())
    {
        return if count == "1" {
            "1 conectado".to_owned()
        } else {
            format!("{count} conectados")
        };
    }
    if let Some(name) = text.strip_prefix("Enter password for ") {
        return format!("Introduce la contraseña de {name}");
    }
    if let Some(ssid) = text.strip_prefix("Account for ") {
        return format!("Cuenta para {ssid}");
    }
    if let Some(rest) = text.strip_prefix("up ") {
        let translated = rest
            .replace(" days", " días")
            .replace(" day", " día")
            .replace(" hours", " horas")
            .replace(" hour", " hora")
            .replace(" minutes", " minutos")
            .replace(" minute", " minuto");
        return format!("activo {translated}");
    }
    text.to_owned()
}

/// Formats an idle lock duration concisely for display in `lang`.
pub(crate) fn format_idle_minutes(lang: Language, minutes: u32) -> String {
    if minutes == 0 {
        return match lang {
            Language::En => "Off".to_owned(),
            Language::Es => "Apagado".to_owned(),
        };
    }
    if minutes < 60 {
        return format!("{minutes} min");
    }
    let hours = minutes / 60;
    let rem = minutes % 60;
    if rem == 0 {
        format!("{hours}h")
    } else {
        format!("{hours}h {rem}m")
    }
}

/// Formats the idle auto-lock subtitle when enabled.
pub(crate) fn format_locks_after(lang: Language, minutes: u32) -> String {
    let duration = format_idle_minutes(lang, minutes);
    match lang {
        Language::En => format!("Locks after {duration} of inactivity"),
        Language::Es => format!("Bloquea tras {duration} de inactividad"),
    }
}

/// Formats the keyboard layout indicator on the lock screen.
pub(crate) fn format_layout_label(lang: Language, name: &str) -> String {
    match lang {
        Language::En => format!("Layout: {name}"),
        Language::Es => format!("Distribución: {name}"),
    }
}

/// Formats the wallpaper empty-directory message.
pub(crate) fn format_no_wallpapers_in(lang: Language, dir: &str) -> String {
    match lang {
        Language::En => format!("No supported wallpapers in {dir}"),
        Language::Es => format!("Sin fondos compatibles en {dir}"),
    }
}

/// Compact relative age shown on notification headers.
pub(crate) fn format_relative_age(lang: Language, now_unix: u64, received_unix: u64) -> String {
    const MINUTE: u64 = 60;
    const HOUR: u64 = MINUTE * 60;
    const DAY: u64 = HOUR * 24;
    const WEEK: u64 = DAY * 7;

    let elapsed = now_unix.saturating_sub(received_unix);
    match elapsed {
        0..MINUTE => match lang {
            Language::En => "now".to_owned(),
            Language::Es => "ahora".to_owned(),
        },
        MINUTE..HOUR => format!("{}m", elapsed / MINUTE),
        HOUR..DAY => format!("{}h", elapsed / HOUR),
        DAY..WEEK => format!("{}d", elapsed / DAY),
        _ => match lang {
            Language::En => format!("{}w", elapsed / WEEK),
            Language::Es => format!("{}sem", elapsed / WEEK),
        },
    }
}

/// Spanish calendar title and Monday-first weekday headers when `Language::Es` is active.
pub(crate) fn spanish_calendar_labels(year: i32, month: u8) -> Option<(String, [String; 7])> {
    const MONTHS: [&str; 12] = [
        "Enero",
        "Febrero",
        "Marzo",
        "Abril",
        "Mayo",
        "Junio",
        "Julio",
        "Agosto",
        "Septiembre",
        "Octubre",
        "Noviembre",
        "Diciembre",
    ];
    let name = MONTHS.get(usize::from(month.checked_sub(1)?))?;
    let weekdays = ["Lun", "Mar", "Mié", "Jue", "Vie", "Sáb", "Dom"].map(str::to_owned);
    Some((format!("{name} {year}"), weekdays))
}

/// Spanish long date for the lock screen (`Sábado, 12 de diciembre de 2026`).
pub(crate) fn spanish_long_date(
    year: i32,
    month: u8,
    day: u8,
    wday_sunday_zero: i32,
) -> Option<String> {
    const WEEKDAYS: [&str; 7] = [
        "Domingo",
        "Lunes",
        "Martes",
        "Miércoles",
        "Jueves",
        "Viernes",
        "Sábado",
    ];
    const MONTHS: [&str; 12] = [
        "enero",
        "febrero",
        "marzo",
        "abril",
        "mayo",
        "junio",
        "julio",
        "agosto",
        "septiembre",
        "octubre",
        "noviembre",
        "diciembre",
    ];
    let weekday = WEEKDAYS.get(usize::try_from(wday_sunday_zero).ok()?)?;
    let month_name = MONTHS.get(usize::from(month.checked_sub(1)?))?;
    Some(format!("{weekday}, {day} de {month_name} de {year}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_code_round_trips_case_insensitively() {
        for lang in Language::ALL {
            assert_eq!(Language::parse(lang.code()), Some(lang));
            assert_eq!(
                Language::parse(&lang.code().to_ascii_uppercase()),
                Some(lang)
            );
        }
        assert_eq!(Language::parse("fr"), None);
        assert_eq!(Language::parse(""), None);
    }

    #[test]
    fn english_passes_through_and_spanish_translates_core_ui() {
        assert_eq!(tr(Language::En, "Settings"), "Settings");
        assert_eq!(tr(Language::Es, "Settings"), "Configuración");
        assert_eq!(tr(Language::Es, "Notifications"), "Notificaciones");
        assert_eq!(tr(Language::Es, "Authentication"), "Autenticación");
        assert_eq!(tr(Language::Es, "MyCustomSSID"), "MyCustomSSID");
        assert_eq!(
            translate_control_text(Language::Es, "Connected · 82%"),
            "Conectado · 82%"
        );
        assert_eq!(
            translate_control_text(Language::Es, "85% · Paired · Disconnected"),
            "85% · Emparejado · Desconectado"
        );
        assert_eq!(
            translate_control_text(Language::Es, "2 connected"),
            "2 conectados"
        );
        assert_eq!(translate_control_text(Language::Es, "Hidden"), "Oculto");
        assert_eq!(
            translate_control_text(Language::Es, "HomeWifi · 82%"),
            "HomeWifi · 82%"
        );
        assert_eq!(
            translate_control_text(Language::Es, "Enter password for Cafe"),
            "Introduce la contraseña de Cafe"
        );
        assert_eq!(
            translate_control_text(Language::Es, "up 0 days, 3 hours, 12 minutes"),
            "activo 0 días, 3 horas, 12 minutos"
        );
    }

    #[test]
    fn spanish_calendar_and_long_date_format_cleanly() {
        let (title, weekdays) = spanish_calendar_labels(2026, 12).unwrap();
        assert_eq!(title, "Diciembre 2026");
        assert_eq!(weekdays[0], "Lun");
        assert_eq!(weekdays[6], "Dom");
        assert_eq!(
            spanish_long_date(2026, 12, 12, 6).as_deref(),
            Some("Sábado, 12 de diciembre de 2026")
        );
    }
}
