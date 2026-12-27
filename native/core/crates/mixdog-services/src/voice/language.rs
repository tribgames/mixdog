//! Whisper transcription language selection.

/// The language codes whisper.cpp accepts; any other code fails the request.
const WHISPER_LANGUAGES: &[&str] = &[
    "en", "zh", "de", "es", "ru", "ko", "fr", "ja", "pt", "tr", "pl", "ca", "nl", "ar", "sv", "it", "id", "hi", "fi", "vi", "he", "uk", "el", "ms", "cs", "ro",
    "da", "hu", "ta", "no", "th", "ur", "hr", "bg", "lt", "la", "mi", "ml", "cy", "sk", "te", "fa", "lv", "bn", "sr", "az", "sl", "kn", "et", "mk", "br", "eu",
    "is", "hy", "ne", "mn", "bs", "kk", "sq", "sw", "gl", "mr", "pa", "si", "km", "sn", "yo", "so", "af", "oc", "ka", "be", "tg", "sd", "gu", "am", "yi", "lo",
    "uz", "fo", "ht", "ps", "tk", "nn", "mt", "sa", "lb", "my", "bo", "tl", "mg", "as", "tt", "haw", "ln", "ha", "ba", "jw", "su", "yue",
];

/// Locale language subtags whisper.cpp knows under another code.
const ALIASES: &[(&str, &str)] = &[("nb", "no"), ("iw", "he"), ("fil", "tl"), ("jv", "jw")];

/// The whisper.cpp code a locale or language id names (`ko-KR`, `en_US.UTF-8`, `zh-Hans` → `ko`, `en`,
/// `zh`). `None` for an empty value, `auto`, a POSIX pseudo-locale (`C`, `POSIX`, `C.UTF-8`), or a
/// language whisper.cpp does not know.
pub fn normalize_whisper_language(value: Option<&str>) -> Option<String> {
    let raw = mixdog_js::js_trim(value.unwrap_or("")).to_lowercase();
    let primary = raw.split(['-', '_', '.', '@']).next().unwrap_or("");
    let code = ALIASES.iter().find(|(alias, _)| *alias == primary).map_or(primary, |(_, code)| code);
    WHISPER_LANGUAGES.contains(&code).then(|| code.to_owned())
}

/// First candidate that names a language, else `auto`.
pub fn detect_device_language<'a>(candidates: impl IntoIterator<Item = Option<&'a str>>) -> String {
    candidates.into_iter().find_map(normalize_whisper_language).unwrap_or_else(|| "auto".to_owned())
}

/// The host's language from the locale variables, then, on Windows, the user locale `system_locale`
/// reads, else `auto`. Elsewhere the system locale adds nothing to the variables: without them it is
/// the `en_US_POSIX` fallback, not a choice anyone made.
pub fn device_language(vars: [Option<String>; 3], windows: bool, system_locale: impl FnOnce() -> String) -> String {
    let system = windows.then(system_locale);
    detect_device_language(vars.iter().chain([&system]).map(Option::as_deref))
}

/// The language a take is transcribed in: the configured `voice.language` (an explicit `auto` stays
/// `auto`), else the user's Mixdog response language (`agent.profile.language`, unless `system`), else
/// what `device` finds (the environment, then the system locale), else `auto`.
pub fn resolve_whisper_language(configured: Option<&str>, profile: Option<&str>, device: impl FnOnce() -> String) -> String {
    let configured = configured.map(mixdog_js::js_trim).filter(|value| !value.is_empty());
    if configured.is_some_and(|value| value.eq_ignore_ascii_case("auto")) {
        return "auto".to_owned();
    }
    normalize_whisper_language(configured)
        .or_else(|| profile.filter(|id| !id.trim().eq_ignore_ascii_case("system")).and_then(|id| normalize_whisper_language(Some(id))))
        .unwrap_or_else(device)
}
