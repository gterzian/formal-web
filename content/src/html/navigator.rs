use js_engine::gc_struct;
use std::thread;

/// <https://html.spec.whatwg.org/#the-navigator-object>
#[gc_struct]
pub(crate) struct Navigator {}

impl Navigator {
    pub(crate) fn new() -> Self {
        Self {}
    }

    /// <https://html.spec.whatwg.org/#dom-navigator-useragent>
    pub(crate) fn user_agent(&self) -> String {
        // The userAgent getter steps are to return this's relevant settings
        // object's environment default `User-Agent` value.
        navigator_user_agent()
    }

    /// <https://html.spec.whatwg.org/#dom-navigator-platform>
    pub(crate) fn platform(&self) -> String {
        // The platform getter steps are to return a string representing the
        // platform on which the browser is executing (e.g. "MacIntel",
        // "Win32", "Linux x86_64", "Linux armv81") or, for privacy and
        // compatibility, a string that is commonly returned on another
        // platform.
        navigator_platform()
    }

    /// <https://html.spec.whatwg.org/#dom-navigator-language>
    pub(crate) fn language(&self) -> String {
        navigator_language()
    }

    /// <https://html.spec.whatwg.org/#dom-navigator-online>
    pub(crate) fn on_line(&self) -> bool {
        // The onLine getter steps are to return true if this's relevant
        // settings object is offline is false; otherwise false.
        true
    }

    /// <https://html.spec.whatwg.org/#dom-navigator-hardwareconcurrency>
    pub(crate) fn hardware_concurrency(&self) -> u64 {
        // The navigator.hardwareConcurrency attribute's getter must return a
        // number between 1 and the number of logical processors potentially
        // available to the user agent. If this cannot be determined, the
        // getter must return 1.
        thread::available_parallelism()
            .map(|parallelism| parallelism.get() as u64)
            .unwrap_or(1)
    }
}

/// <https://html.spec.whatwg.org/#dom-navigator-useragent>
pub(crate) fn navigator_user_agent() -> String {
    String::from("Mozilla/5.0 (formal-web)")
}

/// <https://html.spec.whatwg.org/#dom-navigator-platform>
pub(crate) fn navigator_platform() -> String {
    #[cfg(target_os = "macos")]
    {
        String::from("MacIntel")
    }
    #[cfg(target_os = "linux")]
    {
        String::from("Linux x86_64")
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        String::from("")
    }
}

/// <https://html.spec.whatwg.org/#dom-navigator-language>
pub(crate) fn navigator_language() -> String {
    String::from("en-US")
}
