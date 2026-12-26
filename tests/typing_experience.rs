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
fn transpositions_and_repeated_keys_have_a_safe_default() {
    for (raw, gold) in [
        ("jintain", "今天"),
        ("shagnhai", "上海"),
        ("minngtian", "明天"),
        ("nihoa", "你好"),
        ("meiwnti", "没问题"),
        ("xexie", "谢谢"),
        ("xiexe", "谢谢"),
        ("xuexo", "学习"),
        ("minbai", "明白"),
        ("xhoudao", "收到"),
    ] {
        let mut r = type_raw(raw, 7);
        let first = &r.session().candidates()[0];
        assert!(first.is_spelling(), "{raw}: {first:?}");
        assert!(r.session().ai_input().is_none());
        let update = r.process_key(KeyEvent::plain(Key::Space)).unwrap();
        assert_eq!(update.commit.as_deref(), Some(gold));
        assert!(r.pending_learning().is_empty() && r.pending_promotions().is_empty());
    }
    for raw in [
        "jintian", "bei'jing", "shurfa", "nihao", "shanghai", "zhongguo", "zidao", "xiexie",
        "xuexi", "xiex", "xie'xe", "xi'an",
    ] {
        assert!(
            !type_raw(raw, 7).session().candidates()[0].is_spelling(),
            "{raw}"
        );
    }
}

#[test]
fn strong_abbreviations_beat_unrelated_word_pairs_and_commit_the_real_reading() {
    for (raw, word, reading) in [
        ("wzadh", "无障碍导航", "wu'zhang'ai'dao'hang"),
        ("wuzadh", "无障碍导航", "wu'zhang'ai'dao'hang"),
        ("w'z'a'd'h", "无障碍导航", "wu'zhang'ai'dao'hang"),
        ("wzazm", "无障碍字幕", "wu'zhang'ai'zi'mu"),
        ("wuzams", "无障碍模式", "wu'zhang'ai'mo'shi"),
        ("wzacw", "无障碍车位", "wu'zhang'ai'che'wei"),
        ("ajct", "按键冲突", "an'jian'chong'tu"),
    ] {
        let mut r = type_raw(raw, 5);
        let first = &r.session().candidates_on_current_page()[0];
        assert_eq!(first.text, word, "{raw}");
        assert_eq!(first.comment, reading);
        assert_eq!(r.select_candidate(0).unwrap().commit.as_deref(), Some(word));
        assert_eq!(r.pending_learning().len(), 1);
        assert_eq!(r.pending_learning()[0].pinyin, reading);
        assert!(!r.is_composing());
    }
}

#[test]
fn mixed_spellings_offer_other_dictionary_words_without_stealing_the_default() {
    for (raw, top, alternative) in [
        ("huiyzx", "会议中心", "会议转写"),
        ("wentfx", "问题分析", "问题复现"),
        ("pingmld", "屏幕亮度", "屏幕朗读"),
        ("qujdz", "取绝对值", "取件地址"),
        ("huiyyq", "会议要求", "会议延期"),
    ] {
        for size in [5, 7, 9] {
            let mut r = type_raw(raw, size);
            let page = r.session().candidates_on_current_page();
            assert_eq!(page[0].text, top);
            let index = page
                .iter()
                .position(|c| c.text == alternative)
                .unwrap_or_else(|| panic!("{raw} / {size}: {page:?}"));
            assert_eq!(
                r.session()
                    .candidates()
                    .iter()
                    .filter(|c| c.text == alternative)
                    .count(),
                1
            );
            assert_eq!(
                r.select_candidate(index).unwrap().commit.as_deref(),
                Some(alternative)
            );
        }
    }
}

#[test]
fn abbreviated_competitors_respect_personal_preferences() {
    use flower::engine::CandidatePreference::{Hide, Lower, Pin};
    use flower::user_dictionary::PreferredWord;
    for preference in [Hide, Lower, Pin] {
        let mut data = UserDictionary::default();
        data.preferences.push(PreferredWord {
            pinyin: "hui'yi'zhuan'xie".into(),
            text: "会议转写".into(),
            preference,
        });
        let mut r = EngineRouter::with_page_size(5).unwrap();
        r.set_ranking_snapshot(Arc::new(data.ranking_snapshot()));
        for c in "huiyzx".chars() {
            r.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
        }
        let page = r.session().candidates_on_current_page();
        match preference {
            Pin => assert_eq!(page[0].text, "会议转写"),
            Lower => {
                assert!(page.iter().all(|c| c.text != "会议转写"));
                assert!(r
                    .session()
                    .candidates()
                    .iter()
                    .any(|c| c.text == "会议转写"));
            }
            Hide => assert!(r
                .session()
                .candidates()
                .iter()
                .all(|c| c.text != "会议转写")),
        }
    }
}

#[test]
fn abbreviated_endings_leave_room_for_a_word_and_a_character() {
    for raw in ["cflm", "chifanlm"] {
        let r = type_raw(raw, 7);
        let page = r.session().candidates_on_current_page();
        assert_eq!(page[0].text, "吃饭了吗");
        assert!(page.iter().any(|c| c.text == "吃饭了没"), "{raw}: {page:?}");
        if raw.starts_with("chifan") {
            assert!(page.iter().any(|c| c.text.chars().count() == 1));
            assert!(page.iter().any(|c| c.text == "吃饭"));
        }
    }
}

#[test]
fn uncertain_repairs_need_an_explicit_choice_and_a_successful_permitted_edit() {
    for allowed in [false, true] {
        let mut r = type_raw("zidao", 7);
        assert!(!r.session().candidates()[0].is_spelling());
        assert_eq!(
            r.select_candidate(1).unwrap().commit.as_deref(),
            Some("知道")
        );
        r.finish_repair(allowed);
        for c in "zidao".chars() {
            r.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
        }
        assert_eq!(r.session().candidates()[0].is_spelling(), allowed);
        assert!(r.pending_learning().is_empty());
    }
    assert!(!type_raw("zidao", 7).session().candidates()[0].is_spelling());
}

#[test]
fn word_boundaries_and_adjoining_words_disambiguate_homophones() {
    for (context, raw, gold) in [
        ("", "dayuyanmoxing", "大语言模型"),
        ("", "zhugongzuoshunli", "祝工作顺利"),
        ("", "zhunigongzuoshunli", "祝你工作顺利"),
        ("", "zhu'nin'zhoumoyukuai", "祝您周末愉快"),
        ("", "qingchashoufujian", "请查收附件"),
        ("", "qingquerenshoudao", "请确认收到"),
        ("", "zhujiudian", "住酒店"),
        ("", "womenmingtianzailiaozhegewenti", "我们明天再聊这个问题"),
        ("", "wojintiandaole", "我今天到了"),
        ("", "womenmenkoujianba", "我们门口见吧"),
        ("", "zaishoudaoshanghaihou", "在受到伤害后"),
        ("", "shoudaoshanghai", "受到伤害"),
        ("日本", "benzhou", "本州"),
        ("", "benzhou", "本周"),
        ("项目", "lihui", "例会"),
        ("可能会", "shoudao", "受到"),
    ] {
        let mut r = type_raw("", 7);
        r.set_host_prefix(context);
        for c in raw.chars() {
            r.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
        }
        assert_eq!(
            r.process_key(KeyEvent::plain(Key::Space))
                .unwrap()
                .commit
                .as_deref(),
            Some(gold),
            "{context}:{raw}"
        );
    }
}

#[test]
fn mixed_literals_and_numeric_separators_use_only_current_context() {
    for literal in [
        "3.14",
        "09:30",
        "2026/12/15",
        "v1.2.3",
        "v1.2.3-rc1",
        "0.7.4-beta.2+build7",
        "192.168.1.1",
        "abc123",
        "test.",
        "hello",
        "code",
        "mail@example.com",
        "https://example.org/docs",
        "https://ni:80/ni_hao?ni=hao&wo=ni#ni",
        "https://host/ni%20hao",
        "https://host/ni+hao",
        "https://host/ni-hao",
        "mail@ni_hao.com",
        "C:\\ni_hao\\wen.txt",
        "build_id",
        "user_ni",
        "build_ni_hao2",
        "api_ni42",
        "C:/ni/hao.txt",
        "file:///C:/ni.txt",
        "https://[::1]:8080/ni",
        "HTTPS://example.org/ni",
        "ssh://ni@host/hao",
    ] {
        let mut r = type_raw("", 7);
        let mut doc = String::new();
        for c in literal.chars() {
            r.set_host_prefix(&doc);
            let key = if c.is_ascii_uppercase() {
                KeyEvent::new(Key::Char(c), Modifiers::SHIFT)
            } else {
                KeyEvent::plain(Key::Char(c))
            };
            let predicted = r.test_key(key).unwrap();
            let u = r.process_key(key).unwrap();
            assert_eq!(predicted, u.handled);
            if !u.handled {
                doc.push(c);
            }
            doc.push_str(u.commit.as_deref().unwrap_or_default());
        }
        if r.is_composing() {
            doc.push_str(
                &r.process_key(KeyEvent::plain(Key::Enter))
                    .unwrap()
                    .commit
                    .unwrap(),
            );
        }
        assert_eq!(doc, literal);
        assert!(r.pending_learning().is_empty());
        assert!(r.pending_promotions().is_empty());
    }
    let mut r = type_raw("nihao", 7);
    assert_eq!(
        r.process_key(KeyEvent::plain(Key::Char('.')))
            .unwrap()
            .commit
            .as_deref(),
        Some("你好。")
    );
    r.set_host_prefix("12");
    r.set_host_prefix("");
    assert_eq!(
        r.process_key(KeyEvent::plain(Key::Char('.')))
            .unwrap()
            .commit
            .as_deref(),
        Some("。")
    );
}

#[test]
fn explicit_selection_overrides_the_address_context() {
    let mut r = EngineRouter::from_lexicon_tsv("ni\t你\t100\nni\t泥\t90", 7).unwrap();
    r.set_host_prefix("https://host/");
    for c in "ni".chars() {
        r.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
    }
    r.process_key(KeyEvent::plain(Key::Down)).unwrap();
    let key = KeyEvent::plain(Key::Char('?'));
    assert!(r.test_key(key).unwrap());
    assert_eq!(r.process_key(key).unwrap().commit.as_deref(), Some("泥？"));
    assert_eq!(r.pending_learning()[0].text, "泥");
}

#[test]
fn explicit_partial_highlight_finishes_the_tail_before_punctuation() {
    for (key, expected) in [(Key::Enter, "你好"), (Key::Char(','), "你好，")] {
        let mut r = EngineRouter::from_lexicon_tsv("ni\t你\t10\nhao\t好\t10\nni'hao\t拟好\t999", 7)
            .unwrap();
        for c in "nihao".chars() {
            r.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
        }
        let n = r
            .session()
            .candidates_on_current_page()
            .iter()
            .position(|c| c.text == "你")
            .unwrap();
        assert!(n > 0);
        for _ in 0..n {
            r.process_key(KeyEvent::plain(Key::Down)).unwrap();
        }
        let u = r.process_key(KeyEvent::plain(key)).unwrap();
        assert_eq!(u.commit.as_deref(), Some(expected));
        assert!(!r.is_composing());
    }
}

#[test]
fn unsplit_syllables_and_explicit_boundaries() {
    for (raw, first) in [
        ("dian", "点"),
        ("qian", "前"),
        ("chuan", "传"),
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
fn single_syllable_merges_split_words_by_calibrated_frequency() {
    // 西安 is a frequent phrase (2576), 线 a frequent character (323 × 8), so
    // the split word lands between the frequent characters and the rare ones
    // instead of behind every character of the syllable.
    let r = type_raw("xian", 7);
    let page: Vec<_> = r
        .session()
        .candidates()
        .iter()
        .map(|c| c.text.clone())
        .collect();
    assert_eq!(page[0], "先", "{page:?}");
    let xi = page
        .iter()
        .position(|text| text == "西安")
        .unwrap_or_else(|| panic!("{page:?}"));
    assert!((3..=4).contains(&xi), "{page:?}");
    let rare = page.iter().position(|text| text == "显").expect("显");
    assert!(xi < rare, "{page:?}");
    // A split word below the promotion floor (堤岸 136, 骑岸 257, 除按 337,
    // 苏安 641) ranks behind every character of its syllable, so it stays off
    // the first page the way it did behind the whole character group.
    for (raw, split) in [
        ("dian", "堤岸"),
        ("qian", "骑岸"),
        ("chuan", "除按"),
        ("suan", "苏安"),
    ] {
        let r = type_raw(raw, 7);
        let all = r.session().candidates();
        let position = all
            .iter()
            .position(|c| c.text == split)
            .unwrap_or_else(|| panic!("{raw}: {split} missing"));
        assert!(
            position >= 7,
            "{raw}: {split} reached the first page at {position}"
        );
        assert!(
            !r.session()
                .candidates_on_current_page()
                .iter()
                .any(|c| c.text == split),
            "{raw}: {split} on the first page"
        );
    }
    // A split word above the floor joins the page behind the characters it
    // outranks, but it never passes the syllable's highest-weighted character:
    // 提案 2882 and 图案 5932 both exceed the scaled weight of 天 (2720) and 团
    // (2568) yet stay behind them, 余额 2556 stays behind 月 353 × 8, and 你啊
    // 8086 stays behind 㖸 because that is the syllable's only character.
    for (raw, first, split) in [
        ("tian", "天", "提案"),
        ("tuan", "团", "图案"),
        ("yue", "月", "余额"),
    ] {
        let r = type_raw(raw, 7);
        let page: Vec<_> = r
            .session()
            .candidates()
            .iter()
            .take(7)
            .map(|c| c.text.clone())
            .collect();
        assert_eq!(page[0], first, "{raw}: {page:?}");
        assert!(page.contains(&split.to_owned()), "{raw}: {page:?}");
    }
    let r = type_raw("nia", 7);
    let page = r.session().candidates();
    assert_ne!(page[0].text, "你啊", "{:?}", &page[..page.len().min(7)]);
    assert!(
        page[0].comment == "nia" && page[0].text.chars().count() == 1,
        "nia leads with {:?} at {:?}",
        page[0].text,
        page[0].comment
    );
    assert!(page.iter().any(|c| c.text == "你啊"));
    // The homophones of one syllable keep their own frequency order.
    for (raw, first) in [
        ("dian", "点"),
        ("qian", "前"),
        ("chuan", "传"),
        ("jian", "见"),
    ] {
        let r = type_raw(raw, 7);
        assert_eq!(r.session().candidates()[0].text, first, "{raw}");
    }
}

#[test]
fn shift_enter_leaves_the_host_in_charge_even_during_composition() {
    let newline = KeyEvent::new(Key::Enter, Modifiers::SHIFT);
    assert!(flower::engine::map_windows_virtual_key(13, Modifiers::SHIFT).is_none());
    for raw in ["", "nihao"] {
        let mut router = type_raw(raw, 7);
        assert!(!router.test_key(newline).unwrap());
        let result = router.process_key(newline).unwrap();
        assert!(!result.handled && result.commit.is_none());
        if !raw.is_empty() {
            assert!(router.is_composing());
            assert_eq!(
                router
                    .process_key(KeyEvent::plain(Key::Space))
                    .unwrap()
                    .commit
                    .as_deref(),
                Some("你好")
            );
        }
    }
}

#[test]
fn speculative_homophones_are_removed_from_every_page_without_losing_real_choices() {
    for (raw, keep, reject) in [
        (
            "jianwangqiu",
            &["捡网球", "健忘", "见"][..],
            &["间网球", "见网球", "剑网球", "健忘求", "健忘球", "健忘秋"][..],
        ),
        (
            "jian'wang'qiu",
            &["捡网球"],
            &["间网球", "见网球", "健忘求"],
        ),
        ("jianlanqiu", &["捡篮球"], &["间篮球", "剑篮球", "剪烂求"]),
        ("jiankehu", &["见客户"], &["剑客户", "间客户", "剑客湖"]),
        ("jiantoufa", &["剪头发"], &["间头发", "箭头法"]),
        ("jianzhipian", &["剪纸片", "捡纸片"], &["简直偏", "简直骗"]),
        ("daiyanjing", &["戴眼镜", "带眼镜"], &["待眼睛", "呆眼睛"]),
        ("chifanba", &["吃饭吧"], &["吃饭八", "吃反把"]),
        (
            "qujianwangqiu",
            &["去捡网球"],
            &["区间网球", "去见网球", "取件网球"],
        ),
        ("ququkuaidi", &["去取快递"], &["区区快递", "蛐蛐快递"]),
        ("wojianwangqiu", &["我捡网球"], &["我见网球", "我见妄求"]),
        (
            "tajianwangqiu",
            &["他捡网球", "她捡网球"],
            &["塔尖网球", "他见网球"],
        ),
        ("jianwangqiuba", &["捡网球吧"], &["捡网球把", "捡网球八"]),
        ("nihaoshijie", &["你好世界"], &["你好时节", "你好使节"]),
        ("zaijiama", &["在家吗", "再加码"], &["在即阿妈", "在即阿玛"]),
        ("woshizhongguoren", &["我是中国人"], &["卧室中国人"]),
        ("zaixiangongzuo", &["在线工作", "在西安工作"], &["再现工作"]),
    ] {
        let r = type_raw(raw, 3);
        let all = r.session().candidates();
        for word in keep {
            assert!(all.iter().any(|c| c.text == *word), "lost {raw}/{word}");
        }
        for word in reject {
            assert!(!all.iter().any(|c| c.text == *word), "kept {raw}/{word}");
        }
    }
}

#[test]
fn action_sequences_and_travel_keep_their_readings_and_commit() {
    for (prefix, raw, expected) in [
        ("我在", "xian", "先"),
        ("今天", "xian", "先"),
        ("去", "xian", "先"),
        ("", "jianwangqiu", "捡网球"),
        ("", "jian'wang'qiu", "捡网球"),
        ("", "bangwojianwangqiu", "帮我捡网球"),
        ("", "jianyumaoqiu", "捡羽毛球"),
        ("", "jianpingpangqiu", "捡乒乓球"),
        ("", "jianlanqiu", "捡篮球"),
        ("", "jianzuqiu", "捡足球"),
        ("", "jianyaoshi", "捡钥匙"),
        ("", "jianyingbi", "捡硬币"),
        ("", "jianwangqiupai", "捡网球拍"),
        ("", "jianwangqiuchang", "建网球场"),
        ("", "jianzuqiuchang", "建足球场"),
        ("", "qugongsi", "去公司"),
        ("", "quxuexiao", "去学校"),
        ("", "xianquxuexiao", "先去学校"),
        ("", "xianqugongsi", "先去公司"),
        ("", "qujianwangqiu", "去捡网球"),
        ("", "qukuaidi", "取快递"),
        ("", "quzhengfu", "区政府"),
        ("", "jiankehu", "见客户"),
        ("", "jiantoufa", "剪头发"),
        ("", "jianwangzhan", "建网站"),
        ("", "daiyanjing", "戴眼镜"),
        ("", "xianquchifanba", "先去吃饭吧"),
        ("现在", "xianquchifanba", "先去吃饭吧"),
        ("我们", "xianquchifanba", "先去吃饭吧"),
        ("", "dajiaxianqushangban", "大家先去上班"),
        ("", "xianqushuijiaoba", "先去睡觉吧"),
        ("", "xianqumaicai", "先去买菜"),
        ("", "xiankankan", "先看看"),
        ("", "xianhedianshui", "先喝点水"),
        ("", "xianxiaban", "先下班"),
        ("", "xianqujieren", "先去接人"),
        ("", "xianzuo", "先做"),
        ("", "jinwanquchifan", "今晚去吃饭"),
        ("", "xiaoliquchifan", "小李去吃饭"),
        ("", "wozaichengdu", "我在成都"),
        ("", "wozaixian", "我在西安"),
        ("", "congxianchufa", "从西安出发"),
        ("", "xianjiaotongdaxue", "西安交通大学"),
        ("", "quxianlvyou", "去西安旅游"),
        ("", "quxianchuchai", "去西安出差"),
        ("", "quxiantanqin", "去西安探亲"),
        ("", "tanqin", "弹琴"),
        ("", "xi'anqubeijing", "西安去北京"),
        ("", "shanghaidaobeijing", "上海到北京"),
        ("", "quxiantu", "曲线图"),
        ("", "xianquzhe", "先驱者"),
        ("", "zhuhaijinwanqu", "珠海金湾区"),
    ] {
        let mut router = type_raw("", 7);
        router.set_candidate_width(Some(544));
        router.set_host_prefix(prefix);
        for ch in raw.chars() {
            let key = KeyEvent::plain(Key::Char(ch));
            assert!(router.test_key(key).unwrap());
            assert!(router.process_key(key).unwrap().handled);
        }
        let first = &router.session().candidates_on_current_page()[0];
        assert_eq!(first.text, expected, "{prefix} / {raw}");
        assert!(!first.is_completion() && !first.is_spelling());
        let update = router.process_key(KeyEvent::plain(Key::Space)).unwrap();
        assert_eq!(update.commit.as_deref(), Some(expected));
        assert!(!router.is_composing());
        if expected == "捡网球" {
            assert_eq!(
                router
                    .pending_learning()
                    .iter()
                    .map(|e| (e.pinyin.as_str(), e.text.as_str()))
                    .collect::<Vec<_>>(),
                [("jian", "捡"), ("wang'qiu", "网球")]
            );
        }
        if raw == "xianquchifanba" {
            let words: Vec<_> = router
                .pending_learning()
                .iter()
                .map(|e| (e.pinyin.as_str(), e.text.as_str()))
                .collect();
            assert_eq!(words, [("xian'qu", "先去"), ("chi'fan'ba", "吃饭吧")]);
        }
    }
}

#[test]
fn explicit_homophones_still_commit_and_can_be_learned() {
    for (raw, word) in [("xianqu", "先驱"), ("xi'an", "西安")] {
        let mut router = type_raw(raw, 7);
        let index = router
            .session()
            .candidates_on_current_page()
            .iter()
            .position(|c| c.text == word)
            .unwrap();
        assert_eq!(
            router.select_candidate(index).unwrap().commit.as_deref(),
            Some(word)
        );
        let mut dictionary = UserDictionary::default();
        dictionary
            .remember_commit(
                router.pending_promotions(),
                router.pending_phrase_learning(),
                router.pending_learning(),
                "",
            )
            .unwrap();
        let mut next = type_raw("", 7);
        next.set_ranking_orders(Arc::new(dictionary.rankings.clone()));
        next.set_ranking_snapshot(Arc::new(dictionary.ranking_snapshot()));
        for ch in raw.chars() {
            next.process_key(KeyEvent::plain(Key::Char(ch))).unwrap();
        }
        assert_eq!(next.session().candidates_on_current_page()[0].text, word);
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

fn type_after(prefix: &str, raw: &str, dictionary: &UserDictionary) -> EngineRouter {
    let mut r = EngineRouter::with_page_size(7).unwrap();
    r.set_ranking_snapshot(Arc::new(dictionary.ranking_snapshot()));
    r.set_host_prefix(prefix);
    for ch in raw.chars() {
        r.process_key(KeyEvent::plain(Key::Char(ch))).unwrap();
    }
    r
}

#[test]
fn unsplit_syllables_lead_after_a_host_prefix_too() {
    let dictionary = UserDictionary::default();
    for (prefix, raw, first) in [
        ("我", "dian", "点"),
        ("今天", "qian", "前"),
        ("我在", "chuan", "传"),
        ("我先", "xian", "先"),
        ("我", "jian", "见"),
        ("我今天", "dian", "点"),
    ] {
        let r = type_after(prefix, raw, &dictionary);
        assert_eq!(
            r.session().candidates_on_current_page()[0].text,
            first,
            "{prefix}/{raw}"
        );
    }
    // An explicit separator keeps the split word first even in a host context.
    let r = type_after("我", "di'an", &dictionary);
    assert_eq!(r.session().candidates_on_current_page()[0].text, "堤岸");
}

#[test]
fn only_a_repeatedly_chosen_split_word_outranks_the_syllable() {
    for (count, expected) in [(2, "点"), (3, "堤岸")] {
        let mut dictionary = UserDictionary::default();
        dictionary
            .learned
            .push(flower::user_dictionary::LearnedEntry {
                pinyin: "di'an".into(),
                text: "堤岸".into(),
                count,
            });
        let r = type_after("我", "dian", &dictionary);
        assert_eq!(
            r.session().candidates_on_current_page()[0].text,
            expected,
            "count={count}"
        );
    }
}

#[test]
fn learned_frequency_and_word_links_never_release_a_refused_composition() {
    use flower::engine::WordLink;
    use flower::user_dictionary::LearnedEntry;
    let mut dictionary = UserDictionary {
        selection_sequence: 64,
        ..UserDictionary::default()
    };
    for (pinyin, text) in [("jian", "见"), ("wang'qiu", "网球")] {
        dictionary.learned.push(LearnedEntry {
            pinyin: pinyin.into(),
            text: text.into(),
            count: 32,
        });
    }
    dictionary.word_links.push(WordLink {
        prefix: "见".into(),
        pinyin: "wang'qiu".into(),
        text: "网球".into(),
        count: 32,
        sequence: 64,
    });
    let r = type_after("", "jianwangqiu", &dictionary);
    let all = r.session().candidates();
    assert_eq!(all[0].text, "捡网球");
    for bad in ["见网球", "间网球", "剑网球", "建网球", "件网球"] {
        assert!(!all.iter().any(|c| c.text == bad), "{bad}");
    }
}

#[test]
fn unattested_verb_object_compositions_are_dropped() {
    // Single-character verbs nobody pairs with 网球, the homophone noun next to
    // the same verbs, and the three-character junk readings. The composition
    // gate and a sentence-shaped fallback drop all of them: none may be offered
    // at all, let alone lead the page or sit second.
    for (raw, rejected) in [
        ("tingwangqiu", "听网球"),
        ("tingwangqiu", "听妄求"),
        ("quwangqiu", "去网球"),
        ("quwangqiu", "去往求"),
        ("kanwangqiu", "看网球"),
        ("kanwangqiu", "看望求"),
        ("chiwangqiu", "吃网球"),
        ("chiwangqiu", "痴望求"),
        ("maiwangqiu", "买网球"),
        ("maiwangqiu", "麦网求"),
        ("daiwangqiu", "代网球"),
        ("daiwangqiu", "大王求"),
        ("chuanwangqiu", "除按网球"),
        ("chuanwangqiu", "除按妄求"),
        ("kankouhong", "看口红"),
        ("tingtushuguan", "听图书馆"),
        ("chilanqiuchang", "吃篮球场"),
        ("daikuaidi", "带快递"),
        ("chuanxuexiao", "穿学校"),
    ] {
        let r = type_raw(raw, 7);
        let all = r.session().candidates();
        assert!(
            !all.iter().any(|c| c.text == rejected),
            "{raw}: kept {rejected}"
        );
        let first = &all[0].text;
        assert_ne!(first, rejected, "{raw}");
        assert!(
            !first.ends_with("网球") || first == "打网球" || first == "捡网球",
            "{raw}: first {first}"
        );
    }
}

#[test]
fn homophone_subjects_keep_their_own_sentence() {
    // 他/她/它 share one reading and the same verb-object pair behind them. A
    // different subject is a different sentence, so every subject variant is
    // offered; only the refused homophone verbs stay out.
    for (raw, kept, rejected) in [
        (
            "tajianwangqiu",
            &["他捡网球", "她捡网球"][..],
            &[
                "塔尖网球",
                "他见网球",
                "她见网球",
                "他间网球",
                "她间网球",
                "他剑网球",
                "她剑网球",
            ][..],
        ),
        (
            "taquxuexiao",
            &["他去学校", "她去学校"][..],
            &["塔去学校", "他去学小", "她去学小"][..],
        ),
    ] {
        let r = type_raw(raw, 7);
        let all = r.session().candidates();
        for word in kept {
            assert!(all.iter().any(|c| c.text == *word), "{raw}: lost {word}");
        }
        for word in rejected {
            assert!(!all.iter().any(|c| c.text == *word), "{raw}: kept {word}");
        }
    }
}

#[test]
fn curated_verb_object_pairs_stay_available() {
    for (raw, expected) in [
        ("dawangqiu", "打网球"),
        ("dadianhua", "打电话"),
        ("kandianying", "看电影"),
        ("tingyinyue", "听音乐"),
        ("chifan", "吃饭"),
        ("maicai", "买菜"),
        ("chixigua", "吃西瓜"),
        ("chuanyifu", "穿衣服"),
        ("daiyanjing", "戴眼镜"),
        ("daiyanjing", "带眼镜"),
        ("quxuexiao", "去学校"),
        ("qukuaidi", "取快递"),
        ("jianwangzhan", "建网站"),
        ("jiankehu", "见客户"),
        ("jiantoufa", "剪头发"),
        ("jianwangqiu", "捡网球"),
        ("xianqugongsi", "先去公司"),
        ("maijipiao", "买机票"),
        ("kanbaozhi", "看报纸"),
        ("chihuoguo", "吃火锅"),
        ("hepijiu", "喝啤酒"),
        ("kaiqiche", "开汽车"),
        ("changge", "唱歌"),
        ("yangmao", "养猫"),
        ("yangmao", "羊毛"),
        ("yanggou", "养狗"),
        ("qieshuiguo", "切水果"),
        ("faxiaoxi", "发消息"),
        ("shoukuaidi", "收快递"),
        ("jikuaidi", "寄快递"),
        ("xiudiannao", "修电脑"),
        ("huanshouji", "换手机"),
        ("renglaji", "扔垃圾"),
        ("moyu", "摸鱼"),
        ("xiyifu", "洗衣服"),
        ("dushu", "读书"),
        ("zuofan", "做饭"),
        ("kaihui", "开会"),
        ("xiuche", "修车"),
        ("xiushouji", "修手机"),
        ("nayao", "拿药"),
        ("zuogongzuo", "做工作"),
        ("zuojiawu", "做家务"),
        ("chiyao", "吃药"),
        ("mingtiangongzuo", "明天工作"),
        ("dakaishouji", "打开手机"),
    ] {
        let r = type_raw(raw, 7);
        let all = r.session().candidates();
        assert!(
            all.iter().any(|c| c.text == expected),
            "{raw}: lost {expected}"
        );
    }
    for (raw, expected) in [
        ("dawangqiu", "打网球"),
        ("dadianhua", "打电话"),
        ("kandianying", "看电影"),
        ("tingyinyue", "听音乐"),
        ("chifan", "吃饭"),
        ("maicai", "买菜"),
        ("chixigua", "吃西瓜"),
        ("chuanyifu", "穿衣服"),
        ("daiyanjing", "戴眼镜"),
        ("quxuexiao", "去学校"),
        ("qukuaidi", "取快递"),
        ("jianwangzhan", "建网站"),
        ("jiankehu", "见客户"),
        ("jiantoufa", "剪头发"),
        ("jianwangqiu", "捡网球"),
        ("maijipiao", "买机票"),
        ("kanbaozhi", "看报纸"),
        ("chihuoguo", "吃火锅"),
        ("hepijiu", "喝啤酒"),
        ("kaiqiche", "开汽车"),
        ("changge", "唱歌"),
        ("yanggou", "养狗"),
        ("qieshuiguo", "切水果"),
        ("faxiaoxi", "发消息"),
        ("shoukuaidi", "收快递"),
        ("jikuaidi", "寄快递"),
        ("xiudiannao", "修电脑"),
        ("huanshouji", "换手机"),
        ("renglaji", "扔垃圾"),
        ("moyu", "摸鱼"),
        ("xiyifu", "洗衣服"),
        ("dushu", "读书"),
        ("zuofan", "做饭"),
        ("kaihui", "开会"),
        ("xiuche", "修车"),
        ("xiushouji", "修手机"),
        ("zuogongzuo", "做工作"),
        ("zuojiawu", "做家务"),
        ("chiyao", "吃药"),
        ("nayao", "拿药"),
    ] {
        let r = type_raw(raw, 7);
        assert_eq!(
            r.session().candidates_on_current_page()[0].text,
            expected,
            "{raw}"
        );
    }
}

#[test]
fn sentence_fallback_survives_the_composition_gate() {
    for (raw, expected) in [
        ("woyao", "我要"),
        ("woaini", "我爱你"),
        ("woyaomaicai", "我要买菜"),
        ("jintiantianqi", "今天天气"),
        ("womenzouba", "我们走吧"),
        ("wodeshouji", "我的手机"),
        ("wodemaozi", "我的帽子"),
        ("niqunaer", "你去哪儿"),
        ("mingtiangongzuo", "明天工作"),
        ("mingtianshangban", "明天上班"),
    ] {
        let r = type_raw(raw, 7);
        assert_eq!(
            r.session().candidates_on_current_page()[0].text,
            expected,
            "{raw}"
        );
    }
}

#[test]
fn meaningless_concatenations_are_never_offered() {
    // 用户反例的三族同音拼接：xīwàngshìba（希望是罢）、cíku bā o（词库罢哦）、
    // lóng què shí huì（龙确实会）。事件数、句末语气词和简拼都不再单独放行，
    // 这些文本不得出现在任何候选里。
    for (raw, rejected) in [
        (
            "xiwangshiba",
            &[
                "希望是罢",
                "希望是把",
                "希望是八",
                "希望是爸",
                "希望是拔",
                "希望是巴",
                "希望事罢",
                "希望世罢",
                "希望士罢",
                "西望是罢",
                "希忘是罢",
            ][..],
        ),
        (
            "cikubao",
            &[
                "词库罢哦",
                "词库把哦",
                "词库吧哦",
                "词库八哦",
                "词库爸哦",
                "词库巴哦",
                "词库罢噢",
                "词库把噢",
                "词库罢喔",
                "词库把喔",
                "此库罢哦",
                "次库罢哦",
            ][..],
        ),
        (
            "longqueshui",
            &[
                "龙确实会",
                "隆确实会",
                "笼确实会",
                "聋确实会",
                "拢确实会",
                "龙缺水",
                "隆缺水",
                "笼缺水",
                "龙缺谁",
            ][..],
        ),
    ] {
        let r = type_raw(raw, 7);
        let all = r.session().candidates();
        assert!(!all.is_empty(), "{raw}: no candidates at all");
        for word in rejected {
            assert!(!all.iter().any(|c| c.text == *word), "{raw}: kept {word}");
        }
    }
}

#[test]
fn real_sentences_and_pairs_survive_the_tightened_gate() {
    for (raw, expected) in [
        ("wan'dian'hui", "晚点回"),
        ("deng'dai'yan'shou", "等待验收"),
        ("yi'wan'cheng'chu'gao", "已完成初稿"),
        ("qing'yu'yi'que'ren", "请予以确认"),
        ("dao'lou'xia'gei'wo'da'dian'hua", "到楼下给我打电话"),
        ("ni'wan'shang'ji'dian'dao", "你晚上几点到"),
        ("wo'yao'mai'cai", "我要买菜"),
        ("wo'men'zou'ba", "我们走吧"),
        ("jian'wang'qiu", "捡网球"),
        ("ta'jian'wang'qiu", "他捡网球"),
        ("ta'jian'wang'qiu", "她捡网球"),
        ("wo'shi'zhong'guo'ren", "我是中国人"),
        ("xue'xi'ying'yu", "学习英语"),
        ("kan'wan'dian'ying", "看完电影"),
        ("da'kai'dian'nao", "打开电脑"),
        ("ming'tian'gong'zuo", "明天工作"),
        ("gong'zuo'o", "工作哦"),
    ] {
        let r = type_raw(raw, 7);
        let all = r.session().candidates();
        assert!(
            all.iter().any(|c| c.text == expected),
            "{raw}: lost {expected}"
        );
    }
    let r = type_raw("wo'shi'zhong'guo'ren", 7);
    assert!(
        !r.session()
            .candidates()
            .iter()
            .any(|c| c.text == "卧室中国人"),
        "kept 卧室中国人"
    );
}
