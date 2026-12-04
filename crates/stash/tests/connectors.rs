//! The connector registry's guides: the same steps with the same links in both languages, and the
//! redirect URI the dashboard fills in.

use paseka_stash::connectors::{CONNECTORS, Check};

#[test]
fn every_guide_gives_each_step_in_both_languages_with_https_links() {
    for connector in CONNECTORS {
        let Some(guide) = connector.guide else {
            continue;
        };
        assert_eq!(
            guide.en.lines().count(),
            guide.links.len(),
            "{}",
            connector.name
        );
        assert_eq!(
            guide.ru.lines().count(),
            guide.links.len(),
            "{}",
            connector.name
        );
        let en: Vec<_> = guide.steps("en").collect();
        let ru: Vec<_> = guide.steps("ru").collect();
        for (en, ru) in en.iter().zip(&ru) {
            assert_eq!(en.links, ru.links, "{}", connector.name);
            assert_ne!(en.text, ru.text, "{}", connector.name);
            assert!(!en.text.trim().is_empty(), "{}", connector.name);
            for link in en.links {
                assert!(link.starts_with("https://"), "{link}");
            }
        }
    }
}

#[test]
fn only_an_oauth_guide_names_the_redirect_uri_once_in_the_same_step_of_both_languages() {
    for connector in CONNECTORS {
        let Some(guide) = connector.guide else {
            continue;
        };
        let at = |lang| -> Vec<usize> {
            guide
                .steps(lang)
                .enumerate()
                .filter(|(_, step)| step.text.contains("{redirect_uri}"))
                .map(|(i, step)| {
                    assert_eq!(
                        step.text.matches("{redirect_uri}").count(),
                        1,
                        "{}",
                        step.text
                    );
                    i
                })
                .collect()
        };
        let en = at("en");
        assert_eq!(en, at("ru"), "{}", connector.name);
        let want = usize::from(matches!(connector.check, Check::OAuth(_)));
        assert_eq!(en.len(), want, "{}", connector.name);
    }
}
