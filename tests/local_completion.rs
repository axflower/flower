use flower::engine::{EngineRouter, Key, KeyEvent, Lexicon};

const POEM: &str = "君不见黄河之水天上来";
const READING: &str = "jun'bu'jian'huang'he'zhi'shui'tian'shang'lai";
const WORDS: &str = "jun\t君\t100\nbu\t不\t100\njian\t见\t100\nhuang\t黄\t100\nhe\t河\t100\njun'bu'jian\t君不见\t1000\njun'bu'jian'huang'he\t君不见黄河\t1000\njun'bu'jian'huang'he'zhi'shui'tian'shang'lai\t君不见黄河之水天上来\t500\nwo\t我\t1000";
fn typed(raw: &str) -> EngineRouter {
    let mut r = EngineRouter::from_lexicon_tsv(WORDS, 7).unwrap();
    type_into(&mut r, raw);
    r
}
fn type_into(r: &mut EngineRouter, raw: &str) {
    for c in raw.chars() {
        assert!(r
            .process_key(KeyEvent::plain(Key::Char(c)))
            .unwrap()
            .commit
            .is_none());
    }
}
fn select_completion(r: &mut EngineRouter) -> String {
    let candidates = r.session().candidates_on_current_page();
    let index = candidates
        .iter()
        .position(|c| c.is_completion())
        .expect("completion on first page");
    assert_eq!(candidates[index].display_text(), candidates[index].text);
    assert!(!candidates[index].is_ai() && !candidates[index].is_spelling());
    let result = r.select_candidate(index).unwrap().commit.unwrap();
    assert!(r.pending_learning().is_empty());
    assert!(r.pending_promotions().is_empty());
    assert!(r.pending_phrase_learning().is_empty());
    assert!(r.pending_input().is_empty());
    result
}
#[test]
fn unusable_higher_weight_descendants_do_not_hide_the_next_completion() {
    use flower::engine::CandidatePreference::{Hide, Lower};
    use flower::user_dictionary::{PreferredWord, UserDictionary};
    let words = format!("{WORDS}\njun'bu'jian'le\t军部建了\t2000");
    for preference in [None, Some(Hide), Some(Lower)] {
        let mut r = EngineRouter::from_lexicon_tsv(&words, 7).unwrap();
        let mut data = UserDictionary::default();
        if let Some(preference) = preference {
            data.preferences.push(PreferredWord {
                pinyin: "jun'bu'jian'huang'he".into(),
                text: "君不见黄河".into(),
                preference,
            });
        }
        r.set_ranking_snapshot(std::sync::Arc::new(data.ranking_snapshot()));
        type_into(&mut r, "junbujian");
        assert_eq!(r.session().candidates_on_current_page()[0].text, "君不见");
        let expected = if preference.is_some() {
            POEM
        } else {
            "君不见黄河"
        };
        assert_eq!(select_completion(&mut r), expected);
    }
}

#[test]
fn matching_personal_phrases_and_explicit_pins_win_the_single_completion_slot() {
    use flower::engine::CandidatePreference::{Hide, Lower, Pin};
    use flower::user_dictionary::{PreferredWord, UserDictionary};
    use std::sync::Arc;

    let builtin = "xiang'mu'zu\t项目组\t900\nxiang'mu'zu'cheng'yuan\t项目组成员\t8000\nxiang'mu'zu'li'hui\t项目组例会\t10";
    let personal = Arc::new(
        Lexicon::from_tsv(
            "xiang'mu'zu'zhou'bao\t项目组周报\t50\nxiang'mu'zu'li'hui\t项木组例会\t9999",
        )
        .unwrap(),
    );
    for (use_personal, preference, expected) in [
        (false, None, "项目组成员"),
        (true, None, "项目组周报"),
        (false, Some(Pin), "项目组例会"),
        (true, Some(Pin), "项目组例会"),
        (true, Some(Hide), "项目组成员"),
        (true, Some(Lower), "项目组成员"),
    ] {
        let mut r = EngineRouter::from_lexicon_tsv(builtin, 5).unwrap();
        if use_personal {
            r.set_auto_phrase_lexicon(Some(personal.clone()));
        }
        let mut data = UserDictionary::default();
        if let Some(preference) = preference {
            let (reading, text) = if preference == Pin {
                ("xiang'mu'zu'li'hui", "项目组例会")
            } else {
                ("xiang'mu'zu'zhou'bao", "项目组周报")
            };
            data.preferences.push(PreferredWord {
                pinyin: reading.into(),
                text: text.into(),
                preference,
            });
        }
        r.set_ranking_snapshot(Arc::new(data.ranking_snapshot()));
        type_into(&mut r, "xiangmuzu");
        let page = r.session().candidates_on_current_page();
        assert_eq!(page[0].text, "项目组");
        assert_eq!(page.iter().filter(|c| c.is_completion()).count(), 1);
        assert_eq!(
            select_completion(&mut r),
            expected,
            "{use_personal} {preference:?}"
        );
    }
}

#[test]
fn a_busy_personal_trie_cannot_starve_builtin_completion() {
    let mut personal = String::new();
    for i in 0..600u32 {
        let a = char::from(b'a' + (i / 26) as u8);
        let b = char::from(b'a' + (i % 26) as u8);
        let ch = char::from_u32(0x4e00 + i).unwrap();
        personal.push_str(&format!("jun'bu'jian'h{a}{b}\t军部建{ch}\t10\n"));
    }
    let mut r = EngineRouter::from_lexicon_tsv(WORDS, 7).unwrap();
    r.set_auto_phrase_lexicon(Some(std::sync::Arc::new(
        Lexicon::from_tsv(&personal).unwrap(),
    )));
    type_into(&mut r, "junbujian");
    assert_eq!(select_completion(&mut r), "君不见黄河");
}

#[test]
fn prefix_completion_is_explicit_preserves_first_and_never_learns() {
    for (raw, expected) in [
        ("junbujian", "君不见黄河"),
        ("junbujianhuanghe", POEM),
        ("jun'bu'jian'huang'he'", POEM),
    ] {
        let mut r = typed(raw);
        assert_eq!(r.pending_input(), raw);
        let page = r.session().candidates_on_current_page();
        assert!(!page[0].is_completion());
        assert!(page.len() <= 7);
        assert_eq!(page.iter().filter(|c| c.is_completion()).count(), 1);
        assert_eq!(select_completion(&mut r), expected);
    }
}
#[test]
fn completion_requires_three_whole_syllables_and_is_not_a_full_match_duplicate() {
    for raw in [
        "junbu",
        "junbujia",
        "jbj",
        "junbujianhuanghezhi",
        "junbujianhuanghezhishuitianshanglai",
    ] {
        let r = typed(raw);
        if raw == "junbujianhuanghezhi" {
            assert!(r
                .session()
                .candidates_on_current_page()
                .iter()
                .any(|c| c.is_completion()));
        } else {
            assert!(
                r.session()
                    .candidates_on_current_page()
                    .iter()
                    .all(|c| !c.is_completion()),
                "{raw}"
            );
        }
    }
}
#[test]
fn small_pages_keep_normal_first_and_completion_reachable() {
    for page_size in [1, 2] {
        let mut r = EngineRouter::from_lexicon_tsv(WORDS, page_size).unwrap();
        type_into(&mut r, "junbujianhuanghe");
        assert!(!r.session().candidates_on_current_page()[0].is_completion());
        if page_size == 1 {
            r.next_page().unwrap();
        }
        assert!(r.session().candidates_on_current_page().len() <= page_size);
        assert_eq!(select_completion(&mut r), POEM);
    }
}
#[test]
fn highlighted_completion_uses_the_same_space_and_enter_submission() {
    for key in [Key::Space, Key::Enter] {
        let mut r = typed("junbujianhuanghe");
        let index = r
            .session()
            .candidates_on_current_page()
            .iter()
            .position(|c| c.is_completion())
            .unwrap();
        for _ in 0..index {
            r.process_key(KeyEvent::plain(Key::Right)).unwrap();
        }
        assert_eq!(
            r.process_key(KeyEvent::plain(key))
                .unwrap()
                .commit
                .as_deref(),
            Some(POEM)
        );
        assert!(r.pending_learning().is_empty());
        assert!(r.pending_promotions().is_empty());
        assert!(r.pending_phrase_learning().is_empty());
    }
}
#[test]
fn completion_stays_separate_from_unique_correction_and_ai_source() {
    let mut r = typed("junbujianhuanghe");
    let input = r.ai_input().unwrap();
    assert_eq!(input.source, "君不见黄河");
    let updated = r.apply_ai_candidate(&input, "君不见黄和").unwrap();
    assert!(!updated.candidates[0].is_completion());
    assert!(updated.candidates[1].is_ai());
    assert!(updated.candidates[2].is_completion());
    assert_eq!(
        updated
            .candidates
            .iter()
            .filter(|c| c.is_ai() || c.is_spelling())
            .count(),
        1
    );
    assert_eq!(select_completion(&mut r), POEM);
}
#[test]
fn completion_deletion_cancellation_and_raw_commit_do_not_learn() {
    let mut r = typed("junbujian");
    r.process_key(KeyEvent::plain(Key::Backspace)).unwrap();
    assert!(r
        .session()
        .candidates_on_current_page()
        .iter()
        .all(|c| !c.is_completion()));
    let cancelled = r.process_key(KeyEvent::plain(Key::Escape)).unwrap();
    assert!(cancelled.cancelled && cancelled.commit.is_none());
    assert!(r.pending_learning().is_empty());
    let mut r = typed("junbujianhuanghe");
    assert_eq!(r.commit_raw().commit.as_deref(), Some("junbujianhuanghe"));
    assert!(r.pending_learning().is_empty());
}
#[test]
fn completion_keeps_confirmed_prefix_once_and_converts_entire_output() {
    let mut r = typed("wojunbujianhuanghe");
    let i = r
        .session()
        .candidates_on_current_page()
        .iter()
        .position(|c| c.text == "我")
        .unwrap();
    assert!(r.select_candidate(i).unwrap().commit.is_none());
    assert_eq!(r.pending_input(), "junbujianhuanghe");
    r.project_chinese_script(flower::ChineseScript::Traditional);
    assert_eq!(select_completion(&mut r), "我君不見黃河之水天上來");
}
#[test]
fn builtin_poem_is_retrieved_from_existing_table_and_completed_before_full_input() {
    let lexicon = Lexicon::builtin().unwrap();
    assert!(lexicon
        .lookup(&READING.replace('\'', ""))
        .iter()
        .any(|c| c.text == POEM));
    let mut r = EngineRouter::from_lexicon(lexicon, 7).unwrap();
    type_into(&mut r, "junbujianhuanghe");
    assert_eq!(r.pending_input(), "junbujianhuanghe");
    assert_eq!(select_completion(&mut r), POEM);
}
