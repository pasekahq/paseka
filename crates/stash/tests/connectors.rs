//! The connector registry's guides: the same steps with the same links in both languages.

use paseka_stash::connectors::CONNECTORS;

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
