use flower::engine::{Key, KeyEvent, LearningEvent, PinyinSession};
use flower::user_dictionary::UserDictionary;
use std::sync::Arc;

fn event(text: &str) -> LearningEvent {
    LearningEvent {
        pinyin: "shi".into(),
        text: text.into(),
    }
}

#[test]
fn complete_requests_commit_the_ordinary_reading_and_keep_manual_preferences() {
    use flower::engine::CandidatePreference::{Hide, Pin};
    use flower::user_dictionary::PreferredWord;

    let lexicon = flower::engine::Lexicon::builtin().unwrap();
    let compose = |data: &UserDictionary, prefix: &str, raw: &str| {
        let mut session = PinyinSession::from_lexicon(lexicon.clone(), 9).unwrap();
        session.set_ranking_snapshot(Arc::new(data.ranking_snapshot()));
        session.set_host_prefix(prefix);
        for c in raw.chars() {
            session.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
        }
        session
    };
    let mut data = UserDictionary::default();
    for (raw, expected) in [
        ("womingtianqutushuguan", "我明天去图书馆"),
        ("qingbangwodakaishouji", "请帮我打开手机"),
        ("qingbangwobaocunwenjian", "请帮我保存文件"),
    ] {
        let mut s = compose(&data, "", raw);
        let first = &s.candidates_on_current_page()[0];
        assert_eq!(first.text, expected);
        assert_eq!(first.comment.replace('\'', ""), raw);
        assert_eq!(
            s.process_key(KeyEvent::plain(Key::Space))
                .unwrap()
                .commit
                .as_deref(),
            Some(expected)
        );
        assert_eq!(
            s.pending_learning()
                .iter()
                .map(|word| word.text.as_str())
                .collect::<String>(),
            expected
        );
    }
    let files = |data: &UserDictionary| compose(data, "请保存", "wenjian");
    assert_eq!(files(&data).candidates()[0].text, "文件");
    data.preferences.push(PreferredWord {
        pinyin: "wen'jian".into(),
        text: "稳健".into(),
        preference: Pin,
    });
    assert_eq!(files(&data).candidates()[0].text, "稳健");
    data.preferences[0].text = "文件".into();
    data.preferences[0].preference = Hide;
    assert!(!files(&data)
        .candidates()
        .iter()
        .any(|word| word.text == "文件"));
}

#[test]
fn activities_keep_the_same_meaning_across_split_and_fused_readings() {
    use flower::engine::CandidatePreference::{Hide, Pin};
    use flower::user_dictionary::PreferredWord;
    let lexicon = flower::engine::Lexicon::builtin().unwrap();
    let mut data = UserDictionary::default();
    let compose = |raw: &str, data: &UserDictionary| {
        let mut s = PinyinSession::from_lexicon(lexicon.clone(), 7).unwrap();
        s.set_ranking_snapshot(Arc::new(data.ranking_snapshot()));
        for c in raw.chars() {
            s.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
        }
        s
    };
    for (raw, expected) in [
        ("xueshengzhengzaishangke", "学生正在上课"),
        ("laoshizhengzaixiuxi", "老师正在休息"),
        ("xueshengzaishangke", "学生在上课"),
        ("tongshimingtianqugongsi", "同事明天去公司"),
        ("tongshimingtianqubeijing", "同事明天去北京"),
        ("tongshijintianqingjia", "同事今天请假"),
        ("tongshijinwanjiaban", "同事今晚加班"),
        ("tongshizhengzaikaihui", "同事正在开会"),
        ("tongshi", "同时"),
        ("tongshichuli", "同时处理"),
        ("tongshicanjia", "同时参加"),
        ("qingkuangshangke", "情况尚可"),
        ("kaishishangke", "开始上课"),
    ] {
        let mut s = compose(raw, &data);
        let first = &s.candidates()[0];
        assert_eq!(first.text, expected, "{raw}");
        assert_eq!(first.comment.replace('\'', ""), raw);
        assert!(!first.is_spelling() && !first.is_completion() && !first.is_ai());
        assert_eq!(
            s.select_candidate(0).unwrap().commit.as_deref(),
            Some(expected)
        );
        assert_eq!(
            s.pending_learning()
                .iter()
                .map(|event| event.text.as_str())
                .collect::<String>(),
            expected
        );
    }
    data.preferences.push(PreferredWord {
        pinyin: "tong'shi'zheng'zai'shang'ke".into(),
        text: "同时正在上课".into(),
        preference: Pin,
    });
    let raw = "tongshizhengzaishangke";
    assert_eq!(compose(raw, &data).candidates()[0].text, "同时正在上课");
    data.preferences[0].preference = Hide;
    let s = compose(raw, &data);
    assert_eq!(s.candidates()[0].text, "同事正在上课");
    assert!(!s.candidates().iter().any(|c| c.text == "同时正在上课"));
}

#[test]
fn verified_context_disambiguates_existing_words_and_stops_at_punctuation() {
    let lexicon = flower::engine::Lexicon::builtin().unwrap();
    let snapshot = Arc::new(UserDictionary::default().ranking_snapshot());
    let mut failures = Vec::new();
    for (raw, contexts) in [
        (
            "yuqi",
            [("贷款已", "逾期"), ("项目超出", "预期"), ("说话的", "语气")],
        ),
        (
            "beijing",
            [("图片的", "背景"), ("明天前往", "北京"), ("请修改", "背景")],
        ),
        (
            "fanying",
            [("化学", "反应"), ("如实", "反映"), ("过敏", "反应")],
        ),
        (
            "jilu",
            [("打破世界", "纪录"), ("会议", "记录"), ("刷新", "纪录")],
        ),
        (
            "shishi",
            [("开始", "实施"), ("客观", "事实"), ("支持", "实时")],
        ),
    ] {
        let mut session = PinyinSession::from_lexicon(lexicon.clone(), 7).unwrap();
        session.set_ranking_snapshot(Arc::clone(&snapshot));
        for c in raw.chars() {
            session.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
        }
        let baseline = session.candidates()[0].clone();
        for (prefix, expected) in contexts {
            session.set_host_prefix(prefix);
            let first = &session.candidates()[0];
            if first.text != expected {
                failures.push(format!(
                    "{prefix} + {raw}: expected {expected}, got {}",
                    first.text
                ));
            }
            assert!(!first.is_spelling() && !first.is_completion());
            let mut selected = session.clone();
            assert_eq!(
                selected
                    .process_key(KeyEvent::plain(Key::Space))
                    .unwrap()
                    .commit
                    .as_ref(),
                Some(&first.text)
            );
            session.set_host_prefix(&format!("{prefix}。"));
            assert_eq!(session.candidates()[0], baseline);
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn builtin_common_collocations_are_first_and_commit_the_complete_spelling() {
    use flower::engine::Lexicon;

    let lexicon = Lexicon::builtin().unwrap();
    let snapshot = Arc::new(UserDictionary::default().ranking_snapshot());
    let mut failures = Vec::new();
    for (raw, reading, text) in [
        ("gangcai", "gang'cai", "刚才"),
        ("gangcaishuo", "gang'cai'shuo", "刚才说"),
        ("gangcaijiage", "gang'cai'jia'ge", "钢材价格"),
        ("yuanyuanbugou", "yuan'yuan'bu'gou", "远远不够"),
        ("xianzaide", "xian'zai'de", "现在的"),
        ("erbushi", "er'bu'shi", "而不是"),
        ("bijiaokaohou", "bi'jiao'kao'hou", "比较靠后"),
        ("xianshide", "xian'shi'de", "显示的"),
        ("bijiaokaoqian", "bi'jiao'kao'qian", "比较靠前"),
        ("bijiaoqingchu", "bi'jiao'qing'chu", "比较清楚"),
        ("jintiande", "jin'tian'de", "今天的"),
        ("mingtiande", "ming'tian'de", "明天的"),
        ("changyongde", "chang'yong'de", "常用的"),
        ("yebushi", "ye'bu'shi", "也不是"),
        ("bingbushi", "bing'bu'shi", "并不是"),
        ("tamenbushi", "ta'men'bu'shi", "他们不是"),
        ("zaihoumian", "zai'hou'mian", "在后面"),
        ("zheshiyige", "zhe'shi'yi'ge", "这是一个"),
        ("zheshism", "zhe'shi'shen'me", "这是什么"),
        ("you'de'shi'hou", "you'de'shi'hou", "有的时候"),
        ("kaoshihou", "kao'shi'hou", "考试后"),
        ("laideji", "lai'de'ji", "来得及"),
        ("nh", "ni'hao", "你好"),
    ] {
        let mut session = PinyinSession::from_lexicon(lexicon.clone(), 9).unwrap();
        session.set_ranking_snapshot(Arc::clone(&snapshot));
        for c in raw.chars() {
            session.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
        }
        let first = &session.candidates_on_current_page()[0];
        if (first.text.as_str(), first.comment.as_str()) != (text, reading) {
            failures.push(format!("{raw}: expected {text}/{reading}, got {first:?}"));
            continue;
        }
        assert_eq!(
            session
                .process_key(KeyEvent::plain(Key::Char('1')))
                .unwrap()
                .commit
                .as_deref(),
            Some(text),
            "{raw}: the first candidate must consume the whole input"
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn large_spoken_frequency_gaps_withstand_a_single_selection_of_a_rare_homophone() {
    let mut data = UserDictionary::default();
    for (reading, text) in [("gang'cai", "钢材"), ("yuan'yuan", "袁媛")] {
        data.remember_selection(
            &[LearningEvent {
                pinyin: reading.into(),
                text: text.into(),
            }],
            "",
        )
        .unwrap();
    }
    let snapshot = Arc::new(data.ranking_snapshot());
    let lexicon = flower::engine::Lexicon::builtin().unwrap();
    for (raw, first) in [("gangcai", "刚才"), ("yuanyuanbugou", "远远不够")] {
        let mut session = PinyinSession::from_lexicon(lexicon.clone(), 9).unwrap();
        session.set_ranking_snapshot(Arc::clone(&snapshot));
        for c in raw.chars() {
            session.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
        }
        assert_eq!(session.candidates_on_current_page()[0].text, first, "{raw}");
        if raw == "gangcai" {
            let steel = session
                .candidates_on_current_page()
                .iter()
                .position(|candidate| candidate.text == "钢材")
                .expect("钢材 is a valid homophone for manufacturing contexts");
            assert_eq!(
                session.select_candidate(steel).unwrap().commit.as_deref(),
                Some("钢材")
            );
        }
    }
}

#[test]
fn stronger_segmentation_ranks_an_existing_compound_without_changing_its_identity() {
    let fixture = "jia\t甲\t8388608\nyi\t乙\t8388608\njia'yi\t甲乙\t1\njia'yi\t甲一\t256";
    let mut session = PinyinSession::from_lexicon_tsv(fixture, 9).unwrap();
    session.set_ranking_snapshot(Arc::new(Default::default()));
    for c in "jiayi".chars() {
        session.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
    }
    let candidates = session.candidates_on_current_page();
    assert_eq!(candidates[0].text, "甲乙");
    assert_eq!(
        session.select_candidate(0).unwrap().commit.as_deref(),
        Some("甲乙")
    );
    assert_eq!(
        session.pending_learning(),
        &[LearningEvent {
            pinyin: "jia'yi".into(),
            text: "甲乙".into(),
        }]
    );
}

#[test]
fn a_high_weight_initial_match_does_not_reinterpret_a_typed_syllable() {
    let fixture = "xian'zai'de\t现在的\t1\nxian'zai'di'er\t现在第二\t1048576\n";
    for (raw, preferred, alternate) in [
        ("xianzaide", "现在的", Some("现在第二")),
        ("xianzai'd'e", "现在第二", None),
    ] {
        let mut session = PinyinSession::from_lexicon_tsv(fixture, 9).unwrap();
        session.set_ranking_snapshot(Arc::new(Default::default()));
        for c in raw.chars() {
            session.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
        }
        let candidates = session.candidates_on_current_page();
        assert_eq!(candidates[0].text, preferred, "{raw}: {candidates:?}");
        if let Some(text) = alternate {
            assert!(candidates.iter().any(|candidate| candidate.text == text));
        }
    }
}

#[test]
fn a_common_collocation_keeps_its_homophone_and_respects_personal_selection() {
    let lexicon = flower::engine::Lexicon::builtin().unwrap();
    let mut data = UserDictionary::default();
    let compose = |data: &UserDictionary| {
        let mut session = PinyinSession::from_lexicon(lexicon.clone(), 9).unwrap();
        session.set_ranking_snapshot(Arc::new(data.ranking_snapshot()));
        for c in "kaohou".chars() {
            session.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
        }
        session
    };
    assert_eq!(compose(&data).candidates_on_current_page()[0].text, "靠后");
    // rime-ice 给出"靠后"203、"考后"21 的来源权重后，一次选择不再足以翻盘；
    // 个人选词仍然有效，但需要重复选择才能压过更高的来源权重。
    let mut rounds = 0;
    loop {
        let mut session = compose(&data);
        let exam = session
            .candidates_on_current_page()
            .iter()
            .position(|candidate| candidate.text == "考后" && candidate.comment == "kao'hou")
            .expect("考后 must stay reachable");
        assert_eq!(
            session.select_candidate(exam).unwrap().commit.as_deref(),
            Some("考后")
        );
        data.remember_commit(
            session.pending_promotions(),
            session.pending_phrase_learning(),
            session.pending_learning(),
            "",
        )
        .unwrap();
        rounds += 1;
        if compose(&data).candidates_on_current_page()[0].text == "考后" {
            break;
        }
        assert!(rounds < 24, "个人选词应在有限次重复后压过来源权重");
    }
}

#[test]
fn one_numeric_builtin_selection_changes_close_word_ranking_without_absolute_order() {
    let mut data = UserDictionary::default();
    let mut s =
        PinyinSession::from_lexicon(flower::engine::Lexicon::builtin().unwrap(), 9).unwrap();
    let type_raw = |s: &mut PinyinSession| {
        for c in "huiyi".chars() {
            s.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
        }
    };
    s.set_ranking_snapshot(Arc::new(data.ranking_snapshot()));
    type_raw(&mut s);
    assert_eq!(s.candidates_on_current_page()[0].text, "会议");
    assert_eq!(s.candidates_on_current_page()[1].text, "回忆");
    assert_eq!(
        s.process_key(KeyEvent::plain(Key::Char('2')))
            .unwrap()
            .commit
            .as_deref(),
        Some("回忆")
    );
    data.remember_commit(
        s.pending_promotions(),
        s.pending_phrase_learning(),
        s.pending_learning(),
        "",
    )
    .unwrap();
    assert_eq!(
        data.learned
            .iter()
            .find(|word| word.text == "回忆")
            .unwrap()
            .count,
        1
    );
    s.set_ranking_snapshot(Arc::new(data.ranking_snapshot()));
    type_raw(&mut s);
    assert_eq!(s.candidates_on_current_page()[0].text, "回忆");
    // A large frequency gap is still not an unconditional last-choice override.
    let mut extremes =
        PinyinSession::from_lexicon_tsv("hui'yi\t会议\t4294967295\nhui'yi\t回忆\t1", 9).unwrap();
    extremes.set_ranking_snapshot(Arc::new(data.ranking_snapshot()));
    type_raw(&mut extremes);
    assert_eq!(extremes.candidates_on_current_page()[0].text, "会议");
}

#[test]
fn conversation_words_beat_unrelated_names_without_replacing_source_frequency() {
    let lexicon = flower::engine::Lexicon::builtin().unwrap();
    for (raw, familiar, less_typical) in [
        ("keyi", "可疑", "柯怡"),
        ("keyi", "刻意", "柯怡"),
        ("yiyi", "异议", "一医"),
        ("yijing", "一经", "义井"),
        ("yijing", "意境", "义井"),
        ("shijie", "时节", "使节"),
    ] {
        let mut session = PinyinSession::from_lexicon(lexicon.clone(), 9).unwrap();
        session.set_ranking_snapshot(Arc::new(Default::default()));
        for c in raw.chars() {
            session.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
        }
        let mut ordinary = Vec::new();
        for _ in 0..session.page_count() {
            ordinary.extend(
                session
                    .candidates_on_current_page()
                    .iter()
                    .filter(|c| !c.is_ai() && !c.is_spelling() && !c.is_completion())
                    .map(|c| c.text.clone()),
            );
            session.next_page().unwrap();
        }
        let position = |text: &str| ordinary.iter().position(|word| word == text).unwrap();
        assert!(
            position(familiar) < position(less_typical),
            "{raw}: {ordinary:?}"
        );
    }
}

#[test]
fn builtin_existing_homophone_history_survives_cleared_prefix_and_store_reload() {
    use flower::engine::{LearningEvent, Lexicon};
    use flower::user_dictionary::LearnedEntry;
    let mut data = UserDictionary::default();
    for (text, count) in [("会议", 7), ("回忆", 21)] {
        data.learned.push(LearnedEntry {
            pinyin: "hui'yi".into(),
            text: text.into(),
            count,
        });
        data.remember_selection(
            &[LearningEvent {
                pinyin: "hui'yi".into(),
                text: text.into(),
            }],
            "",
        )
        .unwrap();
    }
    let lexicon = Lexicon::builtin().unwrap();
    let compose = |data: &UserDictionary, prefix: &str| {
        let mut s = PinyinSession::from_lexicon(lexicon.clone(), 9).unwrap();
        s.set_ranking_snapshot(Arc::new(data.ranking_snapshot()));
        s.set_host_prefix(prefix);
        for c in "huiyi".chars() {
            s.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
        }
        s
    };
    // Both competing words already have recent and count bonuses, unlike the
    // empty-history 0.5.17 regression. Select by identity, not a fixed index.
    for prefix in ["", "回忆"] {
        let mut s = compose(&data, prefix);
        let index = s
            .candidates_on_current_page()
            .iter()
            .position(|c| c.text == "回忆" && c.comment == "hui'yi")
            .unwrap();
        assert_eq!(
            s.select_candidate(index).unwrap().commit.as_deref(),
            Some("回忆")
        );
        data.remember_commit(
            s.pending_promotions(),
            s.pending_phrase_learning(),
            s.pending_learning(),
            prefix,
        )
        .unwrap();
    }
    assert_eq!(
        compose(&data, "回忆").candidates_on_current_page()[0].text,
        "回忆"
    );
    assert_eq!(
        compose(&data, "").candidates_on_current_page()[0].text,
        "回忆",
        "clearing host text must not remove the independent recent preference"
    );
    let fixture = Fixture::new();
    let store = fixture.store();
    // Exercise the real schema serialization without using the user's store.
    std::fs::write(store.path(), serde_json::to_vec_pretty(&data).unwrap()).unwrap();
    let restored = store.load().unwrap();
    assert_eq!(
        compose(&restored, "").candidates_on_current_page()[0].text,
        "回忆"
    );
}

#[test]
fn successful_words_count_decay_and_context_are_independent_of_raw_spelling() {
    let mut data = UserDictionary::default();
    for _ in 0..16 {
        data.remember_selection(&[event("市")], "城").unwrap();
        data.remember_selection(&[event("是")], "还").unwrap();
    }
    assert_eq!(data.learned[0].count, 16);
    assert_eq!(data.selection_sequence, 32);
    let snapshot = Arc::new(data.ranking_snapshot());
    let rank = |prefix: &str| {
        let mut session =
            PinyinSession::from_lexicon_tsv("shi\t是\t1024\nshi\t市\t1024", 9).unwrap();
        session.set_ranking_snapshot(snapshot.clone());
        session.set_host_prefix(prefix);
        for c in "shi".chars() {
            session.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
        }
        session.candidates_on_current_page()[0].text.clone()
    };
    assert_eq!(rank("城"), "市");
    assert_eq!(rank("还"), "是");
    let before = snapshot.word_bonus("shi", "市");
    for _ in 0..256 {
        data.remember_selection(&[event("是")], "").unwrap();
    }
    assert!(data.ranking_snapshot().word_bonus("shi", "市") < before);
    assert_eq!(
        data.generation, 0,
        "recency must not consume management generation"
    );
}

#[test]
fn context_changes_pruned_sentence_paths_before_the_final_candidate_list() {
    let mut data = UserDictionary::default();
    for _ in 0..32 {
        data.remember_selection(
            &[
                LearningEvent {
                    pinyin: "shi".into(),
                    text: "市".into(),
                },
                LearningEvent {
                    pinyin: "chang".into(),
                    text: "场".into(),
                },
            ],
            "城",
        )
        .unwrap();
    }
    let mut session = PinyinSession::from_lexicon_tsv(
        "shi\t是\t1024\nshi\t时\t1024\nshi\t事\t1024\nshi\t使\t1024\nshi\t世\t1024\nshi\t十\t1024\nshi\t石\t1024\nshi\t试\t1024\nshi\t市\t1024\nchang\t长\t1024\nchang\t场\t1024\nshi'chang\t是长\t1",
        9,
    )
    .unwrap();
    session.set_ranking_snapshot(Arc::new(data.ranking_snapshot()));
    session.set_host_prefix("城");
    for c in "shichang".chars() {
        session.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
    }
    assert_eq!(session.candidates_on_current_page()[0].text, "市场");
}

#[test]
fn confirmed_prefix_drives_pending_body_and_literal_cancellation_does_not_learn() {
    let mut data = UserDictionary::default();
    for _ in 0..16 {
        data.remember_selection(&[event("市")], "城").unwrap();
        data.remember_selection(&[event("是")], "还").unwrap();
    }
    let mut session =
        PinyinSession::from_lexicon_tsv("cheng\t城\t1024\nshi\t是\t1024\nshi\t市\t1024", 16)
            .unwrap();
    session.set_ranking_snapshot(Arc::new(data.ranking_snapshot()));
    session.set_host_prefix("还");
    for c in "chengshi".chars() {
        session.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
    }
    let partial = session
        .candidates_on_current_page()
        .iter()
        .position(|c| c.text == "城")
        .unwrap();
    session.select_candidate(partial).unwrap();
    assert_eq!(session.candidates_on_current_page()[0].text, "市");
    let ai = session.ai_input();
    if let Some(ai) = ai {
        assert!(
            !format!("{ai:?}").contains('还'),
            "host context must not flow into AI"
        );
    }
    session.commit_raw();
    assert!(session.pending_learning().is_empty());
    session
        .process_key(KeyEvent::plain(Key::Char('s')))
        .unwrap();
    session.process_key(KeyEvent::plain(Key::Escape)).unwrap();
    assert!(session.pending_learning().is_empty());
}

#[test]
fn no_personal_evidence_falls_back_to_frequency_not_saved_absolute_order() {
    let mut session = PinyinSession::from_lexicon_tsv("shi\t是\t8192\nshi\t市\t128", 9).unwrap();
    session.set_ranking_snapshot(Arc::new(Default::default()));
    for c in "shi".chars() {
        session.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
    }
    assert_eq!(session.candidates_on_current_page()[0].text, "是");
}

#[test]
fn finite_word_cost_prevents_unigram_reward_accumulation_without_forbidding_splits() {
    let mut session = PinyinSession::from_lexicon_tsv(
        "shi\t是\t65536\nchang\t长\t65536\nshi'chang\t市场\t16384",
        9,
    )
    .unwrap();
    session.set_ranking_snapshot(Arc::new(Default::default()));
    for c in "shichang".chars() {
        session.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
    }
    assert_eq!(session.candidates_on_current_page()[0].text, "市场");
    session.select_candidate(0).unwrap();
    assert_eq!(
        session.pending_learning(),
        &[LearningEvent {
            pinyin: "shi'chang".into(),
            text: "市场".into()
        }]
    );
}

#[test]
fn fixed_builtin_samples_report_recall_first_and_top_three_separately() {
    // Public fixed lexical probes, not a measured real-user quality claim.
    let probes = [
        ("wenti", "问题"),
        ("shijie", "世界"),
        ("shijian", "时间"),
        ("yingshe", "映射"),
    ];
    for ranked in [false, true] {
        let mut recalled = 0;
        let mut first = 0;
        let mut top_three = 0;
        for (raw, gold) in probes {
            let mut session = PinyinSession::new().unwrap();
            session.set_candidate_width(Some(4096));
            if ranked {
                session.set_ranking_snapshot(Arc::new(Default::default()));
            }
            for c in raw.chars() {
                session.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
            }
            let mut ordinary = Vec::new();
            for page in 0..session.page_count() {
                assert_eq!(session.page(), page);
                ordinary.extend(
                    session
                        .candidates_on_current_page()
                        .iter()
                        .filter(|c| !c.is_ai() && !c.is_spelling() && !c.is_completion())
                        .map(|c| c.text.clone()),
                );
                if page + 1 < session.page_count() {
                    session.next_page().unwrap();
                }
            }
            let rank = ordinary.iter().position(|text| text == gold);
            recalled += usize::from(rank.is_some());
            first += usize::from(rank == Some(0));
            top_three += usize::from(rank.is_some_and(|rank| rank < 3));
            eprintln!("ranked={ranked} raw={raw} gold={gold} ordinary_rank={rank:?}");
        }
        eprintln!("fixed lexical probes ranked={ranked}: recall={recalled}/4 first={first}/4 top3={top_three}/4");
        assert_eq!(
            recalled, 4,
            "ranking must retain these fixed lexical choices"
        );
    }
}

#[test]
fn builtin_same_reading_preserves_context_with_independent_recent_preference() {
    use flower::engine::Lexicon;
    let lexicon = Lexicon::builtin().unwrap();
    let mut data = UserDictionary::default();
    let compose = |data: &UserDictionary, prefix: &str| {
        let mut session = PinyinSession::from_lexicon(lexicon.clone(), 9).unwrap();
        session.set_ranking_snapshot(Arc::new(data.ranking_snapshot()));
        session.set_host_prefix(prefix);
        for c in "yingshe".chars() {
            session.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
        }
        session
    };
    assert_eq!(
        compose(&data, "").candidates_on_current_page()[0].text,
        "映射",
        "rime-ice 权重让映射成为该读音的来源词频首选"
    );
    assert_eq!(
        compose(&data, "函数").candidates_on_current_page()[0].text,
        "映射",
        "before personal context evidence, the builtin frequency winner is unchanged"
    );
    for _ in 0..32 {
        for (prefix, gold) in [("含沙", "影射"), ("函数", "映射")] {
            let mut session = compose(&data, prefix);
            let mut selected = false;
            for _ in 0..session.page_count() {
                if let Some(index) = session
                    .candidates_on_current_page()
                    .iter()
                    .position(|c| c.text == gold && c.comment == "ying'she")
                {
                    assert_eq!(
                        session.select_candidate(index).unwrap().commit.as_deref(),
                        Some(gold)
                    );
                    assert_eq!(
                        session.pending_learning(),
                        &[LearningEvent {
                            pinyin: "ying'she".into(),
                            text: gold.into()
                        }]
                    );
                    // Publish only the successful, canonical ordinary selection.
                    data.remember_selection(session.pending_learning(), prefix)
                        .unwrap();
                    selected = true;
                    break;
                }
                session.next_page().unwrap();
            }
            assert!(
                selected,
                "builtin ordinary candidate {gold} must remain reachable"
            );
        }
    }
    assert_eq!(
        compose(&data, "含沙").candidates_on_current_page()[0].text,
        "影射"
    );
    assert_eq!(
        compose(&data, "函数").candidates_on_current_page()[0].text,
        "映射"
    );
    let mut without_links = data.clone();
    without_links.word_links.clear();
    assert_eq!(
        compose(&without_links, "函数").candidates_on_current_page()[0].text,
        "映射",
        "the latest same-reading choice now works without a learned prefix"
    );
    without_links.recent_words.clear();
    assert_eq!(
        compose(&without_links, "函数").candidates_on_current_page()[0].text,
        "映射",
        "equal word counts and public prior alone still fall back to source frequency"
    );
    assert_eq!(
        compose(&data, "").candidates_on_current_page()[0].text,
        "映射",
        "the last explicit selection is independent of host prefix"
    );
}

struct Fixture(std::path::PathBuf);
impl Fixture {
    fn new() -> Self {
        let base = std::env::var_os("FLOWER_TEST_SCRATCH").expect("isolated test scratch required");
        let path = std::path::PathBuf::from(base).join(format!(
            "local-ranking-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn store(&self) -> flower::user_dictionary::DictionaryStore {
        flower::user_dictionary::DictionaryStore::new(self.0.join("dictionary.json"))
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn transaction_merges_concurrent_counts_and_disable_revokes_queued_selection() {
    let fixture = Fixture::new();
    let path = fixture.0.join("dictionary.json");
    let workers: Vec<_> = (0..4)
        .map(|_| {
            let path = path.clone();
            std::thread::spawn(move || {
                let store = flower::user_dictionary::DictionaryStore::new(path);
                for _ in 0..8 {
                    store
                        .commit_selection_if_generation(0, &[], &[], &[event("市")], "城")
                        .unwrap();
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap();
    }
    let store = fixture.store();
    let data = store.load().unwrap();
    assert_eq!(data.learned[0].count, 32);
    assert_eq!(data.selection_sequence, 32);
    assert_eq!(data.word_links[0].count, 32);
    let before = std::fs::read(store.path()).unwrap();
    assert!(store
        .commit_selection_if_generation(
            0,
            &[],
            &[],
            &[
                event("市"),
                LearningEvent {
                    pinyin: "bad!".into(),
                    text: "是".into()
                }
            ],
            "城"
        )
        .is_err());
    assert_eq!(std::fs::read(store.path()).unwrap(), before);
    let mut worker = flower::user_dictionary::LearningWorker::start(store.clone(), 0).unwrap();
    store.set_learning_enabled(false).unwrap();
    worker
        .submit_selection_commit(&[], &[], &[event("市")], "城")
        .unwrap();
    worker.shutdown().unwrap();
    assert_eq!(store.load().unwrap().learned[0].count, 32);
    store.clear_learning().unwrap();
    let cleared = store.load().unwrap();
    assert!(
        cleared.learned.is_empty()
            && cleared.recent_words.is_empty()
            && cleared.word_links.is_empty()
    );
    assert_eq!(cleared.selection_sequence, 0);
}

#[test]
fn sequence_overflow_rebases_ages_without_reusing_generation() {
    let mut data = UserDictionary::default();
    data.remember_selection(&[event("市")], "城").unwrap();
    data.selection_sequence = u64::MAX;
    data.recent_words[0].sequence = u64::MAX;
    data.word_links[0].sequence = u64::MAX;
    data.remember_selection(&[event("是")], "").unwrap();
    assert_eq!(data.selection_sequence, 2049);
    assert_eq!(data.recent_words[0].sequence, 2048);
    assert_eq!(data.generation, 0);
    assert!(data.ranking_snapshot().word_bonus("shi", "市") > 0);
}

#[test]
fn overflow_keeps_words_in_the_extended_recency_window() {
    let mut data = UserDictionary::default();
    data.remember_selection(&[event("市")], "").unwrap();
    data.selection_sequence = u64::MAX;
    data.recent_words[0].sequence = u64::MAX - 1100;
    let before = data.ranking_snapshot().word_bonus("shi", "市");
    assert!(
        before > 32,
        "the extended recent component is still effective"
    );
    data.remember_selection(&[event("是")], "").unwrap();
    assert_eq!(data.ranking_snapshot().word_bonus("shi", "市"), before);
    assert_eq!(data.generation, 0);
}

#[test]
fn overflow_preserves_the_still_active_independent_same_reading_preference() {
    let mut data = UserDictionary::default();
    data.remember_selection(&[event("市")], "").unwrap();
    data.selection_sequence = u64::MAX;
    data.recent_words[0].sequence = u64::MAX - 1000;
    let before = data.ranking_snapshot().word_bonus("shi", "市");
    assert_eq!(before, 32 + 70 + 6);
    // A different reading advances activity without transferring shi's choice.
    data.remember_selection(
        &[LearningEvent {
            pinyin: "si".into(),
            text: "四".into(),
        }],
        "",
    )
    .unwrap();
    assert_eq!(data.ranking_snapshot().word_bonus("shi", "市"), before);
    assert_eq!(data.selection_sequence, 2049);
    assert_eq!(data.generation, 0);
}

#[test]
fn recent_and_link_lru_limits_and_saturating_counts_are_enforced() {
    use flower::engine::{RecentWord, WordLink};
    use flower::user_dictionary::{LearnedEntry, MAX_LEARNING_COUNT};
    let mut data = UserDictionary {
        selection_sequence: 8192,
        ..UserDictionary::default()
    };
    for i in 0..8192u32 {
        let text = char::from_u32(0x4e00 + i).unwrap().to_string();
        data.learned.push(LearnedEntry {
            pinyin: "shi".into(),
            text: text.clone(),
            count: MAX_LEARNING_COUNT,
        });
        if i < 4096 {
            data.recent_words.push(RecentWord {
                pinyin: "shi".into(),
                text: text.clone(),
                sequence: u64::from(i) + 1,
            });
        }
        data.word_links.push(WordLink {
            prefix: "城".into(),
            pinyin: "shi".into(),
            text,
            count: MAX_LEARNING_COUNT,
            sequence: u64::from(i) + 1,
        });
    }
    data.remember_selection(&[event("耀")], "城").unwrap();
    assert_eq!(data.recent_words.len(), 4096);
    assert_eq!(data.word_links.len(), 8192);
    assert!(!data.recent_words.iter().any(|word| word.text == "一"));
    assert!(!data.word_links.iter().any(|word| word.text == "一"));
    let last = data.learned[8191].text.clone();
    data.remember_selection(&[event(&last)], "城").unwrap();
    assert_eq!(data.learned[8191].count, MAX_LEARNING_COUNT);
    assert_eq!(data.word_links.last().unwrap().count, MAX_LEARNING_COUNT);
    assert_eq!(data.word_links.last().unwrap().sequence, 8194);
}

#[test]
fn new_records_share_the_existing_global_record_budget() {
    use flower::engine::{RecentWord, WordLink};
    use flower::user_dictionary::{DictionaryError, LearnedEntry};
    let mut data = UserDictionary {
        selection_sequence: 1,
        ..UserDictionary::default()
    };
    data.learned = (0..99_999u32)
        .map(|i| LearnedEntry {
            pinyin: "shi'shi".into(),
            text: format!(
                "{}{}",
                char::from_u32(0x4e00 + i / 20000).unwrap(),
                char::from_u32(0x4e00 + i % 20000).unwrap()
            ),
            count: 1,
        })
        .collect();
    data.recent_words.push(RecentWord {
        pinyin: "shi".into(),
        text: "市".into(),
        sequence: 1,
    });
    data.word_links.push(WordLink {
        prefix: "城".into(),
        pinyin: "shi".into(),
        text: "市".into(),
        count: 1,
        sequence: 1,
    });
    assert!(matches!(
        data.lexicon_tsv(),
        Err(DictionaryError::LimitExceeded)
    ));
}
