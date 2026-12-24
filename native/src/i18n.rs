//! UI translations. The language packs are compiled into the exe and only the
//! active one is parsed, so no extra files are needed on disk.

use serde_json::Value;

pub struct Lang {
    pub code: &'static str,
    pub name: &'static str,
    json: &'static str,
}

macro_rules! lang {
    ($code:expr, $name:expr, $file:expr) => {
        Lang {
            code: $code,
            name: $name,
            json: include_str!(concat!("../../resources/langs/", $file)),
        }
    };
}

pub static LANGS: &[Lang] = &[
    lang!("en", "English (US)", "en.json"),
    lang!("es", "Español", "es.json"),
    lang!("fr", "Français", "fr.json"),
];

/// Language code that matches the Windows display language.
pub fn system_language() -> &'static str {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;
        let langid = unsafe { GetUserDefaultUILanguage() };
        let primary = langid & 0x3ff;
        return match primary {
            0x0a => "es",
            0x0c => "fr",
            _ => "en",
        };
    }
    #[allow(unreachable_code)]
    "en"
}

pub struct I18n {
    dict: Value,
    en: Value,
}

impl I18n {
    pub fn load(setting: &str) -> I18n {
        let en: Value = serde_json::from_str(
            LANGS
                .iter()
                .find(|l| l.code == "en")
                .map(|l| l.json)
                .unwrap_or("{}"),
        )
        .unwrap_or(Value::Null);
        let code = if setting == "system" {
            system_language().to_string()
        } else {
            setting.to_string()
        };
        let dict = LANGS
            .iter()
            .find(|l| l.code == code)
            .and_then(|l| serde_json::from_str::<Value>(l.json).ok())
            .unwrap_or_else(|| en.clone());
        I18n { dict, en }
    }

    fn lookup<'a>(val: &'a Value, key: &str) -> Option<&'a Value> {
        let mut cur = val;
        for part in key.split('.') {
            cur = cur.get(part)?;
        }
        Some(cur)
    }

    fn pick(val: Option<&Value>) -> Option<String> {
        match val? {
            Value::String(s) => Some(s.clone()),
            Value::Object(map) => map
                .get("other")
                .or_else(|| map.get("one"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            _ => None,
        }
    }

    pub fn t(&self, key: &str) -> String {
        Self::pick(Self::lookup(&self.dict, key))
            .or_else(|| Self::pick(Self::lookup(&self.en, key)))
            .unwrap_or_else(|| key.to_string())
    }

    pub fn tf(&self, key: &str, args: &[(&str, &str)]) -> String {
        let mut s = self.t(key);
        for (name, value) in args {
            s = s.replace(&format!("{{{}}}", name), value);
        }
        s
    }
}
