//! Built-in Latin/mixed vocabulary and emoticon (颜文字) candidates.
//!
//! Both tables are project data merged into the builtin index at build time.
//! They must be reachable in Chinese mode, must not disturb the Chinese words
//! that share their keystrokes, and must never become personal vocabulary.

use flower::engine::{Key, KeyEvent, Lexicon, PinyinSession};
use flower::user_dictionary::UserDictionary;

const EMOTICON: &str = "(●'◡'●)";

fn typed(raw: &str) -> PinyinSession {
    let mut session = PinyinSession::from_lexicon(Lexicon::builtin().unwrap(), 9).unwrap();
    for character in raw.chars() {
        session
            .process_key(KeyEvent::plain(Key::Char(character)))
            .unwrap();
    }
    session
}

fn page(session: &PinyinSession) -> Vec<String> {
    session
        .candidates_on_current_page()
        .iter()
        .map(|candidate| candidate.text.clone())
        .collect()
}

#[test]
fn builtin_offers_latin_mixed_and_emoticon_rows_in_chinese_mode() {
    for (raw, expected) in [
        ("hello", "hello"),
        ("wifi", "WiFi"),
        ("qqkongjian", "QQ空间"),
        ("qq'kong'jian", "QQ空间"),
        ("wifi'mi'ma", "wifi密码"),
        ("vip'hui'yuan", "VIP会员"),
        ("pdf'zhuan'huan", "PDF转换"),
        ("xixi", EMOTICON),
        ("kaixin", "(｡◕‿◕｡)"),
        ("keai", "(｡♥‿♥｡)"),
        ("mengmengda", "(๑•̀ㅁ•́๑)✧"),
    ] {
        let page = page(&typed(raw));
        assert!(
            page.iter().any(|text| text == expected),
            "{raw}: {page:?} lacks {expected:?}"
        );
    }
    // The Chinese words sharing the keystrokes stay in front of an emoticon,
    // and an exact Latin word is the only reading of its own key.
    assert_eq!(page(&typed("keai"))[0], "可爱");
    assert_eq!(page(&typed("hello"))[0], "hello");
    assert_eq!(page(&typed("qqkongjian"))[0], "QQ空间");
    assert!(
        !page(&typed("xixi"))[0].starts_with('('),
        "{:?}",
        page(&typed("xixi"))
    );
}

#[test]
fn emoticon_switch_drops_only_the_emoticon_table() {
    let mut session = typed("xixi");
    let before = page(&session);
    assert!(before.iter().any(|text| text == EMOTICON), "{before:?}");
    let chinese: Vec<String> = before
        .iter()
        .filter(|text| text.chars().all(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)))
        .cloned()
        .collect();
    assert!(!chinese.is_empty(), "{before:?}");

    session.set_emoji_candidates(false);
    let after = page(&session);
    assert!(!after.iter().any(|text| text.starts_with('(')), "{after:?}");
    for word in &chinese {
        assert!(
            after.iter().any(|text| text == word),
            "turning emoticons off removed the Chinese word {word:?}: {after:?}"
        );
    }
    // Latin and mixed rows are not emoticon rows and stay available.
    assert!(page(&typed("hello")).iter().any(|text| text == "hello"));
    assert!(page(&typed("qqkongjian"))
        .iter()
        .any(|text| text == "QQ空间"));

    session.set_emoji_candidates(true);
    assert!(page(&session).iter().any(|text| text == EMOTICON));
}

#[test]
fn committing_an_emoticon_or_latin_word_never_learns() {
    for (raw, expected) in [("xixi", EMOTICON), ("hello", "hello")] {
        let mut session = typed(raw);
        let index = page(&session)
            .iter()
            .position(|text| text == expected)
            .unwrap_or_else(|| panic!("{raw}: {expected:?} is not offered"));
        let update = session.select_candidate(index).unwrap();
        assert_eq!(update.commit.as_deref(), Some(expected));
        assert!(!session.is_composing());
        assert!(session.pending_learning().is_empty());
        assert!(session.pending_phrase_learning().is_empty());

        let mut dictionary = UserDictionary::default();
        dictionary
            .remember_commit(
                session.pending_promotions(),
                session.pending_phrase_learning(),
                session.pending_learning(),
                "我",
            )
            .expect("a committed candidate with no learning event is a valid batch");
        assert!(dictionary.learned.is_empty(), "{raw}");
        assert!(dictionary.auto_phrases.is_empty(), "{raw}");
    }
}
