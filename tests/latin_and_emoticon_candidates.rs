//! Built-in Latin/mixed vocabulary and emoticon (颜文字) candidates.
//!
//! Both tables are project data merged into the builtin index at build time.
//! They must be reachable in Chinese mode, must not disturb the Chinese words
//! that share their keystrokes, and must never become personal vocabulary.

use flower::engine::{Key, KeyEvent, Lexicon, PinyinSession};
use flower::user_dictionary::UserDictionary;

const EMOTICON: &str = "(●'◡'●)";

#[test]
fn supplemental_rows_are_in_the_production_index_and_commit() {
    let lexicon = Lexicon::builtin().unwrap();
    let practical = flower_dict::default_tables()
        .find(|table| table.id == "practical")
        .expect("practical entries must be included by the locked dependency");
    assert_eq!(
        practical.tsv,
        include_str!("../data/lexicon/practical_phrases.tsv")
    );
    for (tsv, count) in [
        (include_str!("../data/lexicon/english.tsv"), 3031),
        (include_str!("../data/lexicon/mixed.tsv"), 259),
        (include_str!("../data/lexicon/practical_phrases.tsv"), 256),
    ] {
        let mut words = std::collections::HashSet::new();
        for row in flower_dict::entries(tsv) {
            let row = row.unwrap();
            assert!(words.insert(row.text), "duplicate {}", row.text);
            let exact = lexicon.lookup(&row.pinyin.replace('\'', ""));
            assert!(
                exact
                    .iter()
                    .any(|c| c.text == row.text && c.comment == row.pinyin),
                "{row:?}"
            );
        }
        assert_eq!(words.len(), count);
    }
    for (raw, word) in [
        ("typescript", "TypeScript"),
        ("pypi", "PyPI"),
        ("websocket", "WebSocket"),
        ("notebooklm", "NotebookLM"),
        ("powerpoint", "PowerPoint"),
        ("bluetooth", "Bluetooth"),
        ("sanddayin", "3D打印"),
        ("ergwangluo", "2G网络"),
        ("androidbanben", "Android版本"),
        ("tibug", "提bug"),
        ("usbkou", "USB口"),
        ("upan", "U盘"),
        ("xguangpian", "X光片"),
        ("weishengsuc", "维生素C"),
        ("achukou", "A出口"),
        ("asizhi", "A4纸"),
        ("ctjiancha", "CT检查"),
        ("ios'ban", "iOS版"),
        ("dayuyanmoxing", "大语言模型"),
        ("dyymx", "大语言模型"),
        ("dayuymx", "大语言模型"),
        ("huiyilianjie", "会议链接"),
        ("cikugengxin", "词库更新"),
        ("wuzhangaimoshi", "无障碍模式"),
        ("qucanma", "取餐码"),
        ("ditiechengchema", "地铁乘车码"),
        ("zaixianguahao", "在线挂号"),
        ("jiazhanghuizhi", "家长回执"),
        ("wuyebaoxiu", "物业报修"),
        ("wuzhangaidaohang", "无障碍导航"),
        ("huiyigaiqi", "会议改期"),
        ("chongxinpeidui", "重新配对"),
        ("cailiaobuzheng", "材料补正"),
        ("cikujiaoyan", "词库校验"),
        ("bujiaozuoye", "补交作业"),
        ("bujiaozuoye", "不交作业"),
        ("zxgh", "在线挂号"),
        ("jzhz", "家长回执"),
        ("wuyebx", "物业报修"),
        ("hygq", "会议改期"),
        ("chongxpd", "重新配对"),
        ("clbz", "材料补正"),
        ("ckjy", "词库校验"),
    ] {
        let mut session = typed(raw);
        let candidates = session.candidates_on_current_page();
        if raw == "bujiaozuoye" {
            assert_eq!(candidates[0].text, "不交作业");
        }
        let index = candidates
            .iter()
            .position(|c| c.text == word && !c.is_completion() && !c.is_spelling() && !c.is_ai())
            .unwrap_or_else(|| panic!("{raw}: {candidates:?}"));
        assert_eq!(
            session.select_candidate(index).unwrap().commit.as_deref(),
            Some(word)
        );
        assert!(!session.is_composing());
    }
}

#[test]
fn ranked_labels_share_the_page_with_chinese_or_existing_aliases() {
    for (raw, first, label) in [
        ("cli", "处理", "CLI"),
        ("guid", "规定", "GUID"),
        ("gui", "归", "GUI"),
        ("lan", "蓝", "LAN"),
        ("fyi", "法医", "FYI"),
        ("jre", "加热", "JRE"),
        ("dll", "带来了", "DLL"),
        ("github", "github", "GitHub"),
        ("python", "python", "Python"),
        ("bji", "编辑", "B级"),
        ("c'ji", "刺激", "C级"),
        ("dji", "打击", "D级"),
    ] {
        let mut s = PinyinSession::from_lexicon(Lexicon::builtin().unwrap(), 9).unwrap();
        s.set_ranking_snapshot(std::sync::Arc::new(
            UserDictionary::default().ranking_snapshot(),
        ));
        for ch in raw.chars() {
            s.process_key(KeyEvent::plain(Key::Char(ch))).unwrap();
        }
        for size in [9, 5, 3, 1, 5] {
            s.set_page_size(size).unwrap();
            let current = page(&s);
            assert_eq!(current[0], first);
            assert!(
                size == 1 || current.iter().any(|w| w == label),
                "{raw}: {current:?}"
            );
            assert_eq!(s.candidates().iter().filter(|c| c.text == label).count(), 1);
        }
        let index = page(&s).iter().position(|w| w == label).unwrap();
        assert_eq!(
            s.select_candidate(index).unwrap().commit.as_deref(),
            Some(label)
        );
        assert!(s.pending_learning().is_empty());
        assert!(s.pending_promotions().is_empty());
    }
}

#[test]
fn short_labels_preserve_pinned_and_hidden_words_and_explicit_selection() {
    use flower::engine::CandidatePreference::{Hide, Pin};
    use flower::user_dictionary::PreferredWord;

    let lexicon = Lexicon::builtin().unwrap();
    let mut data = UserDictionary::default();
    data.preferences.push(PreferredWord {
        pinyin: "cheng'li".into(),
        text: "成立".into(),
        preference: Pin,
    });
    data.preferences.push(PreferredWord {
        pinyin: "chu'li".into(),
        text: "处理".into(),
        preference: Hide,
    });
    let mut session = PinyinSession::from_lexicon(lexicon, 5).unwrap();
    session.set_ranking_snapshot(std::sync::Arc::new(data.ranking_snapshot()));
    for ch in "cli".chars() {
        session.process_key(KeyEvent::plain(Key::Char(ch))).unwrap();
    }
    assert_eq!(page(&session)[0], "成立");
    assert!(page(&session).iter().any(|w| w == "CLI"));
    assert!(!session.candidates().iter().any(|c| c.text == "处理"));
    assert_eq!(
        session.select_candidate(0).unwrap().commit.as_deref(),
        Some("成立")
    );
    assert_eq!(session.pending_learning()[0].text, "成立");

    for raw in ["gui", "lan", "cli", "guid"] {
        let mut s = typed(raw);
        let literal = raw.to_ascii_uppercase();
        let words = page(&s);
        assert!(is_han_text(&words[0]), "{raw}: {words:?}");
        let i = words.iter().position(|w| w == &literal).unwrap();
        assert_eq!(s.select_candidate(i).unwrap().commit, Some(literal));
        assert!(s.pending_learning().is_empty());
        assert!(s.pending_promotions().is_empty());
    }
}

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
fn installing_or_reweighting_the_download_keeps_emoticon_metadata() {
    let builtin = Lexicon::builtin().unwrap();
    for overlay in [
        include_str!("../data/lexicon/kaomoji.tsv"),
        "xixi\t(●'◡'●)\t300\nxixi\t西溪\t350",
    ] {
        let lexicon = builtin.with_overlay(overlay).unwrap();
        let mut session = PinyinSession::from_lexicon(lexicon, 9).unwrap();
        for c in "xixi".chars() {
            session.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
        }
        let before = page(&session);
        assert!(is_han_text(&before[0]), "{before:?}");
        assert!(before.iter().any(|word| word == EMOTICON), "{before:?}");
        assert_eq!(
            before.iter().filter(|text| text.starts_with('(')).count(),
            1
        );
        session.set_emoji_candidates(false);
        for _ in 0..session.page_count() {
            let after = page(&session);
            assert!(!after.iter().any(|text| text.starts_with('(')), "{after:?}");
            session.next_page().unwrap();
        }
    }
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
    for (raw, expected) in [
        ("xixi", EMOTICON),
        ("hello", "hello"),
        ("qqkongjian", "QQ空间"),
    ] {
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
        assert!(session.pending_promotions().is_empty(), "{raw}");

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
        assert!(dictionary.rankings.is_empty(), "{raw}");
    }
}

#[test]
fn personal_ranking_excludes_unlearnable_rows_but_keeps_extension_han() {
    let fixture = "xiao\t笑\t100\nxiao\t小\t90\nxiao\t😀\t80\nxiao\txiao\t70\nxiao\t𠀀\t60";
    for expected in ["笑", "😀", "𠀀"] {
        let mut session = PinyinSession::from_lexicon_tsv(fixture, 9).unwrap();
        for c in "xiao".chars() {
            session.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
        }
        let index = page(&session)
            .iter()
            .position(|word| word == expected)
            .unwrap();
        assert_eq!(
            session.select_candidate(index).unwrap().commit.as_deref(),
            Some(expected)
        );
        let mut dictionary = UserDictionary::default();
        dictionary
            .remember_commit(
                session.pending_promotions(),
                session.pending_phrase_learning(),
                session.pending_learning(),
                "",
            )
            .unwrap();
        if expected == "😀" {
            assert!(session.pending_learning().is_empty());
            assert!(dictionary.rankings.is_empty());
        } else {
            assert_eq!(session.pending_learning()[0].text, expected);
            let order = &session.pending_promotions()[0].order;
            assert_eq!(order.candidates.len(), 3);
            assert!(order
                .candidates
                .iter()
                .all(|c| c.text.chars().all(flower::engine::is_han)));
        }
    }
}

fn is_han_text(text: &str) -> bool {
    text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
}

#[test]
fn common_english_words_are_offered_without_displacing_chinese() {
    // The everyday English rows of `data/lexicon/english.tsv` are reachable from
    // Chinese mode, and brand rows keep their canonical casing.
    for (raw, expected) in [
        ("school", "school"),
        ("chatgpt", "ChatGPT"),
        ("teacher", "teacher"),
        ("student", "student"),
        ("computer", "computer"),
        ("yeah", "yeah"),
        ("code", "code"),
        ("bug", "bug"),
        ("word", "word"),
        ("excel", "Excel"),
        ("news", "news"),
        ("facebook", "Facebook"),
        ("wechat", "WeChat"),
    ] {
        let page = page(&typed(raw));
        assert!(
            page.iter().any(|text| text == expected),
            "{raw}: {page:?} lacks {expected:?}"
        );
    }
    // Readings shared with common Chinese characters keep the character first:
    // the low table weight is what holds the Latin row behind it.
    assert_eq!(page(&typed("he"))[0], "和");
    for raw in [
        "me", "an", "you", "she", "can", "fan", "man", "pan", "sun", "run", "die", "lie", "tie",
        "pin", "wan", "eye",
    ] {
        let page = page(&typed(raw));
        assert!(
            is_han_text(&page[0]),
            "{raw}: {page:?} starts with a Latin row"
        );
    }
    // Two-letter replies reach Chinese only through the abbreviation lane, which
    // the engine always places behind a whole-word Latin row; the Chinese
    // candidates must still stay on the same page.
    for raw in ["so", "go", "to", "do", "we"] {
        let page = page(&typed(raw));
        assert_eq!(page[0], raw, "{raw}: {page:?}");
        assert!(
            page.iter().skip(1).any(|text| is_han_text(text)),
            "{raw}: {page:?} lost its Chinese abbreviations"
        );
    }
}

#[test]
fn english_words_never_invent_a_latin_han_composition() {
    // Typing an English word may not turn its initials into a Chinese phrase:
    // "chatgpt" used to offer chat | 光谱图. A candidate that mixes Latin
    // letters with Han characters is a dictionary row (QQ空间, wifi密码) and
    // nothing else.
    for raw in ["chatgpt", "school", "computer", "teacher", "student"] {
        let page = page(&typed(raw));
        for text in &page {
            let latin = text.chars().any(|c| c.is_ascii_alphanumeric());
            let han = text.chars().any(|c| !c.is_ascii() && c.is_alphanumeric());
            assert!(
                !(latin && han),
                "{raw}: invented mixed row {text:?} in {page:?}"
            );
        }
    }
}
