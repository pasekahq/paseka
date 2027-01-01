//! The nature of an attribute by the words of its name.

use paseka_lasting::{Nature, nature, residence, working_rule};

#[test]
fn whole_words_in_any_case_tell_a_lasting_attribute_from_a_changing_one() {
    for (attribute, told) in [
        ("birthday", Nature::Lasting),
        ("birth_city", Nature::Lasting),
        ("country_of_origin", Nature::Lasting),
        ("education_level", Nature::Lasting),
        ("Citizenship", Nature::Lasting),
        ("full_name", Nature::Lasting),
        ("surname", Nature::Lasting),
        ("employer_name", Nature::Changing),
        ("home_city", Nature::Changing),
        ("employer", Nature::Changing),
        ("Job-Role", Nature::Changing),
        ("english level", Nature::Changing),
        ("capacity", Nature::Untold),
        ("nickname", Nature::Untold),
        ("partner", Nature::Untold),
        ("", Nature::Untold),
    ] {
        assert_eq!(nature(attribute), told, "{attribute:?}");
    }
}

#[test]
fn a_rule_of_the_assistants_work_is_told_from_what_is_the_persons_own() {
    for rule in [
        "code_tasks_policy",
        "code_task_rule",
        "Code-Tasks-Rule",
        "attachments_retention",
        "question_format",
        "deploy_process",
        "outreach_authorization",
        "logical_day_end",
        "screen_time_day_boundary",
        "favorite_test_city",
    ] {
        assert!(working_rule(rule), "{rule}");
    }
    for own in [
        "insurance_policy",
        "policy",
        "rule",
        "morning_no_chats_rule",
        "evening_work_cutoff",
        "work_authorization",
        "immigration_process",
        "debit_card_rule",
        "tasks",
        "code",
        "dress_code",
        "current_projects",
        "blood_test",
        "birthday",
        "city",
        // `task` and `day` stand inside other words.
        "multitasking_rule",
        "birthday_boundary",
        "",
    ] {
        assert!(!working_rule(own), "{own:?}");
    }
}

#[test]
fn a_place_where_a_person_lives_is_told_from_other_places() {
    for home in [
        "home_city",
        "address",
        "Home-Address",
        "country",
        "country_of_residence",
        "current_location",
        "home_district",
        "residence",
    ] {
        assert!(residence(home), "{home:?}");
    }
    for other in [
        "birth_city",
        "hometown",
        "legal_address",
        "registration_city",
        "residence_permit",
        "employer_city",
        "favorite_test_city",
        "home",
        "",
    ] {
        assert!(!residence(other), "{other:?}");
    }
}
