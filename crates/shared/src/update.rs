use serde::{Deserialize, Serialize};

/// Где сейчас новая версия приложения.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum UpdateState {
    /// Стоит последняя версия или проверки ещё не было.
    #[default]
    None,
    /// Вышла, но не скачана: автообновление выключено или телефон на мобильном интернете.
    Available {
        version: String,
    },
    Downloading {
        version: String,
    },
    /// Скачана и ждёт, когда пользователю будет удобно перезапуститься.
    Ready {
        version: String,
    },
    Installing {
        version: String,
    },
}

/// Новее ли `offered`, чем `current`. Предварительные версии обновлением не считаются.
pub fn is_newer(offered: &str, current: &str) -> bool {
    let parse = |text: &str| -> Option<Vec<u32>> {
        let parts: Vec<u32> = text
            .trim_start_matches('v')
            .split('.')
            .map(|p| p.parse().ok())
            .collect::<Option<_>>()?;
        (parts.len() == 3).then_some(parts)
    };
    match (parse(offered), parse(current)) {
        (Some(offered), Some(current)) => offered > current,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_as_numbers() {
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("v1.0.0", "0.10.0"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.2.0"));
        assert!(!is_newer("0.2.0-beta", "0.1.0"));
        assert!(!is_newer("мусор", "0.1.0"));
    }
}
