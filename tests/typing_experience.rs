use flower::user_dictionary::UserDictionary;
use flower::{EngineRouter, Key, KeyEvent, Modifiers};
use std::sync::Arc;

fn type_raw(raw: &str, size: usize) -> EngineRouter {
    let mut r = EngineRouter::with_page_size(size).unwrap();
    r.set_ranking_snapshot(Arc::new(UserDictionary::default().ranking_snapshot()));
    for c in raw.chars() {
        let key = KeyEvent::plain(Key::Char(c));
        assert!(r.test_key(key).unwrap());
        r.process_key(key).unwrap();
    }
    r
}

#[test]
fn unsplit_syllables_and_explicit_boundaries() {
    for (raw, first) in [
        ("dian", "点"),
        ("jian", "见"),
        ("jiang", "将"),
        ("liang", "两"),
        ("xian", "先"),
        ("di'an", "堤岸"),
        ("ji'an", "吉安"),
        ("xi'an", "西岸"),
    ] {
        let s = type_raw(raw, 7);
        assert_eq!(s.session().candidates()[0].text, first, "{raw}");
        if raw.contains('\'') {
            assert!(s
                .session()
                .candidates()
                .iter()
                .all(|c| c.comment != raw.replace('\'', "")));
        }
    }
}

#[test]
fn destination_particle_and_erhua_contrasts() {
    for (raw, first) in [
        ("woyaoqubeijing", "我要去北京"),
        ("woqushanghai", "我去上海"),
        ("woqushanghaichuchai", "我去上海出差"),
        ("shanghaichuchai", "上海出差"),
        ("beijingchuchai", "北京出差"),
        ("shanghaigongzuo", "上海工作"),
        ("huanbeijingyanse", "换背景颜色"),
        ("mingtianqubeijing", "明天去北京"),
        ("yihuirlaijiewo", "一会儿来接我"),
        ("wozaishanghai", "我在上海"),
        ("huanbeijing", "换背景"),
        ("shoudaoshanghai", "受到伤害"),
        ("qubeijing", "去北京"),
        ("xiabanya", "下班呀"),
        ("haoya", "好呀"),
        ("xiexiela", "谢谢啦"),
        ("yihuirjian", "一会儿见"),
        ("womenyihuirjian", "我们一会儿见"),
        ("womenyihuierjian", "我们一会儿见"),
        ("ruanjian", "软件"),
        ("nhm", "你好吗"),
        ("jintianwanshangyoukongma", "今天晚上有空吗"),
    ] {
        let mut r = type_raw(raw, 7);
        assert_eq!(r.session().candidates()[0].text, first, "{raw}");
        assert_eq!(
            r.process_key(KeyEvent::plain(Key::Space))
                .unwrap()
                .commit
                .as_deref(),
            Some(first)
        );
    }
}
#[test]
fn near_complete_alternative_remains_available_without_losing_prefixes() {
    for size in [1, 3, 7, 9] {
        let r = type_raw("woyaoqubeijing", size);
        let page = r.session().candidates_on_current_page();
        assert_eq!(page.len(), size);
        assert_eq!(page[0].text, "我要去北京");
        if size > 1 {
            assert!(page.iter().any(|c| c.text == "我要去背景"));
            assert!(page.iter().any(|c| c.text.chars().count() < 4));
        }
    }
    let r = type_raw("woxiangyao", 7);
    assert!(!r
        .session()
        .candidates()
        .iter()
        .any(|c| c.is_completion() && !c.text.starts_with("我想要")));
}
#[test]
fn literal_enter_and_fixed_arrows_do_not_change_space_or_learn_english() {
    for word in ["hello", "code", "input"] {
        let mut r = type_raw(word, 7);
        r.set_input_options(true, true);
        assert_eq!(
            r.process_key(KeyEvent::plain(Key::Enter))
                .unwrap()
                .commit
                .as_deref(),
            Some(word)
        );
        assert!(r.pending_learning().is_empty());
        assert!(r.pending_promotions().is_empty());
    }
    let mut r = type_raw("nihao", 7);
    r.set_input_options(true, true);
    let press = |r: &mut EngineRouter, k| r.process_key(KeyEvent::plain(k)).unwrap();
    press(&mut r, Key::Down);
    let left = press(&mut r, Key::Left);
    assert_eq!(left.preedit_caret_utf16, Some(4));
    assert_eq!(left.highlighted, Some(1));
    assert_eq!(press(&mut r, Key::Right).preedit_caret_utf16, Some(5));
    press(&mut r, Key::Up);
    assert_eq!(press(&mut r, Key::Space).commit.as_deref(), Some("你好"));
    let mut r = EngineRouter::from_lexicon_tsv("ni\t你\t100\nhao\t好\t100", 7).unwrap();
    r.set_input_options(true, true);
    for c in "nihao".chars() {
        press(&mut r, Key::Char(c));
    }
    let index = r
        .session()
        .candidates_on_current_page()
        .iter()
        .position(|c| c.text == "你")
        .unwrap();
    r.select_candidate(index).unwrap();
    assert_eq!(press(&mut r, Key::Enter).commit.as_deref(), Some("你hao"));
}
#[test]
fn edge_page_and_unassigned_digit() {
    let mut r = EngineRouter::from_lexicon_tsv("ni\t你\t100\nni\t泥\t90", 7).unwrap();
    for c in "ni".chars() {
        r.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
    }
    for key in [Key::Down, Key::PageDown, Key::PageUp] {
        assert_eq!(
            r.process_key(KeyEvent::plain(key)).unwrap().highlighted,
            Some(1)
        );
    }
    assert_eq!(
        r.process_key(KeyEvent::plain(Key::Char('9')))
            .unwrap()
            .commit
            .as_deref(),
        Some("ni9")
    );
    assert!(r.pending_learning().is_empty());
}
#[test]
fn prediction_is_pure_and_matches_real_edits() {
    let mut r = EngineRouter::from_lexicon_tsv("ni\t你\t100\nhao\t好\t100", 7).unwrap();
    for c in "nihao".chars() {
        r.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
    }
    for k in [
        Key::Char('a'),
        Key::Char('A'),
        Key::Char('9'),
        Key::Char('0'),
        Key::Char('\''),
        Key::Delete,
        Key::Backspace,
        Key::Down,
        Key::Left,
        Key::PageDown,
        Key::Escape,
        Key::Enter,
        Key::Space,
    ] {
        for m in [
            Modifiers::NONE,
            Modifiers::SHIFT,
            Modifiers::CONTROL,
            Modifiers::ALT,
            Modifiers::META,
        ] {
            let e = KeyEvent::new(k, m);
            let before = format!("{r:?}");
            assert_eq!(r.test_key(e), r.clone().process_key(e).map(|u| u.handled));
            assert_eq!(before, format!("{r:?}"));
        }
    }
    r.process_key(KeyEvent::plain(Key::Escape)).unwrap();
    for _ in 0..128 {
        r.process_key(KeyEvent::plain(Key::Char('q'))).unwrap();
    }
    let e = KeyEvent::plain(Key::Char('a'));
    assert_eq!(r.test_key(e), r.process_key(e).map(|u| u.handled));
}
