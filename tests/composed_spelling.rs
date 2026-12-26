use flower::engine::{Key, KeyEvent, PinyinSession};

fn type_text(s: &mut PinyinSession, raw: &str) {
    for c in raw.chars() {
        s.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
    }
}

const WORDS: &str = "jin'tian\t今天\t1000\nzao'shang\t早上\t900\nwo'men\t我们\t1000\ngong'zuo\t工作\t900\nxue'xi\t学习\t800";

#[test]
fn valid_mixed_word_keeps_ordinary_identity_when_also_a_spelling_proposal() {
    let mut session =
        PinyinSession::from_lexicon_tsv("zui'tai\t醉态\t1000\nzui'ti\t嘴替\t100", 9).unwrap();
    type_text(&mut session, "zuit");
    let index = session
        .candidates_on_current_page()
        .iter()
        .position(|c| c.text == "嘴替" && c.comment == "zui'ti")
        .expect("a valid mixed match must not be replaced by a spelling identity");
    assert!(!session.candidates_on_current_page()[index].is_spelling());
    assert_eq!(
        session.select_candidate(index).unwrap().commit.as_deref(),
        Some("嘴替")
    );
    assert_eq!(session.pending_learning().len(), 1);
    assert_eq!(session.pending_learning()[0].pinyin, "zui'ti");
    assert_eq!(session.pending_learning()[0].text, "嘴替");
}

#[test]
fn a_correct_word_survives_all_four_edit_types_in_the_other_word() {
    for (raw, gold) in [
        ("jintainzaoshang", "今天早上"),
        ("jintianzaosahng", "今天早上"),
        ("jintianzaoshagn", "今天早上"),
        ("jintianzaohang", "今天早上"),
        ("jintianzqoshang", "今天早上"),
        ("jintianzaoshangq", "今天早上"),
        ("jintianzaooshang", "今天早上"),
        ("gongzuoxuexo", "工作学习"),
        ("womengongzuoo", "我们工作"),
    ] {
        let mut s = PinyinSession::from_lexicon_tsv(WORDS, 9).unwrap();
        type_text(&mut s, raw);
        let mut committed = false;
        for page in 0..s.page_count() {
            if let Some(index) = s
                .candidates_on_current_page()
                .iter()
                .position(|c| c.text == gold && c.is_spelling())
            {
                assert_eq!(
                    s.select_candidate(index).unwrap().commit.as_deref(),
                    Some(gold),
                    "{raw}"
                );
                assert!(s.pending_input().is_empty());
                assert!(s.pending_learning().is_empty());
                assert!(s.pending_promotions().is_empty());
                assert!(s.pending_phrase_learning().is_empty());
                committed = true;
                break;
            }
            if page + 1 < s.page_count() {
                s.next_page().unwrap();
            }
        }
        assert!(committed, "{raw} -> {gold}");
    }
}

#[test]
fn sentence_repair_keeps_motion_verbs_and_long_dictionary_entries() {
    use std::sync::Arc;
    let mut failures = Vec::new();
    for (raw, expected) in [
        ("jintiandetianqihenhaoo", "今天的天气很好"),
        ("qingbangwodakaidiannaoo", "请帮我打开电脑"),
        ("laoshiqhengzaibangongshi", "老师正在办公室"),
        ("laoshihengzaibangongshi", "老师正在办公室"),
        ("laoshizhengzaibangongshii", "老师正在办公室"),
        ("qlaoshizhengzaibangongshi", "老师正在办公室"),
        ("laoshiohutianquxuexiao", "老师后天去学校"),
        ("pengyouingtianlaiwojia", "朋友明天来我家"),
        ("qpengyoumingtianlaiwojia", "朋友明天来我家"),
        ("tongxuehzengzaitushuguan", "同学正在图书馆"),
        ("xueshengzhengzaishangkee", "学生正在上课"),
        ("womingqianqutushuguan", "我明天去图书馆"),
        ("womingianqutushuguan", "我明天去图书馆"),
        ("womingtianqutushuguann", "我明天去图书馆"),
        ("qwomingtianqutushuguan", "我明天去图书馆"),
        ("mingtainquxuexiao", "明天去学校"),
        ("jintainqutushuguan", "今天去图书馆"),
        ("woxiangqaiyibuxinshouji", "我想买一部新手机"),
        ("woxiangqaiyitaidiannao", "我想买一台电脑"),
        ("woxiangmaiyibuxinshoujii", "我想买一部新手机"),
        ("xuerunishquixingzhou", "学如逆水行舟"),
        ("xuerunishuixingzho", "学如逆水行舟"),
        ("querunishuixingzhou", "学如逆水行舟"),
    ] {
        for ranked in [false, true] {
            let mut s = PinyinSession::new().unwrap();
            if ranked {
                s.set_ranking_snapshot(Arc::new(Default::default()));
            }
            type_text(&mut s, raw);
            let page = s.candidates_on_current_page();
            let Some(pos) = page
                .iter()
                .position(|c| c.text == expected && c.is_spelling())
            else {
                failures.push((
                    raw,
                    ranked,
                    page.iter()
                        .find(|c| c.is_spelling())
                        .map(|c| c.text.clone()),
                ));
                continue;
            };
            assert_eq!(page.iter().filter(|c| c.is_spelling()).count(), 1);
            assert_eq!(
                s.select_candidate(pos).unwrap().commit.as_deref(),
                Some(expected)
            );
            assert!(s.pending_learning().is_empty() && s.pending_promotions().is_empty());
            assert!(s.pending_phrase_learning().is_empty());
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn restore_one_missing_initial_only_with_both_sides_of_the_clause() {
    for (raw, goal) in [
        ("jintianetianqihenhao", "今天的天气很好"),
        ("mingtianeanpai", "明天的安排"),
        ("zhoumoehuiyi", "周末的会议"),
        ("qingbangodakaidiannao", "请帮我打开电脑"),
        ("nengbangoqueren", "能帮我确认"),
        ("mafanbangojiancha", "麻烦帮我检查"),
        ("woxiangaiyibuxinshouji", "我想买一部新手机"),
        ("woyaoaiyitaidiannao", "我要买一台电脑"),
    ] {
        for ranked in [false, true] {
            let mut s = PinyinSession::new().unwrap();
            if ranked {
                s.set_ranking_snapshot(std::sync::Arc::new(Default::default()));
            }
            type_text(&mut s, raw);
            let page = s.candidates_on_current_page();
            assert!(!page[0].is_spelling(), "{raw}");
            let pos = page
                .iter()
                .position(|c| c.text == goal && c.is_spelling())
                .unwrap_or_else(|| panic!("{raw} ranked={ranked}: {page:?}"));
            assert_eq!(
                s.select_candidate(pos).unwrap().commit.as_deref(),
                Some(goal)
            );
            assert!(s.pending_learning().is_empty() && s.pending_promotions().is_empty());
            assert!(s.pending_phrase_learning().is_empty());
        }
    }
}

#[test]
fn personal_preferences_block_a_recovered_initial() {
    use flower::engine::CandidatePreference::{Hide, Lower};
    use flower::user_dictionary::{PreferredWord, UserDictionary};

    for preference in [Hide, Lower] {
        let mut data = UserDictionary::default();
        data.preferences.push(PreferredWord {
            pinyin: "qing'bang'wo'da'kai'dian'nao".into(),
            text: "请帮我打开电脑".into(),
            preference,
        });
        let mut s = PinyinSession::new().unwrap();
        s.set_ranking_snapshot(std::sync::Arc::new(data.ranking_snapshot()));
        type_text(&mut s, "qingbangodakaidiannao");
        assert!(s.candidates().iter().all(|c| c.text != "请帮我打开电脑"));
    }
}

#[test]
fn whole_words_containing_an_independent_vowel_keep_their_normal_commit() {
    for (raw, word) in [
        ("taema", "他饿吗"),
        ("womenebue", "我们饿不饿"),
        ("jintianelema", "今天饿了吗"),
        ("jintianhene", "今天很饿"),
        ("zhegeqie", "这个企鹅"),
        ("zhegejine", "这个金额"),
        ("jintianyue", "今天余额"),
        ("zhegeeluanshi", "这个鹅卵石"),
        ("tamenxiangai", "他们相爱"),
        ("woxiangaini", "我想爱你"),
    ] {
        let mut s = PinyinSession::new().unwrap();
        s.set_ranking_snapshot(std::sync::Arc::new(Default::default()));
        type_text(&mut s, raw);
        assert_eq!(s.candidates()[0].text, word, "{raw}");
        assert!(
            s.candidates().iter().all(|c| !c.is_spelling()),
            "{raw}: {:?}",
            s.candidates_on_current_page()
        );
        assert_eq!(
            s.process_key(KeyEvent::plain(Key::Space))
                .unwrap()
                .commit
                .as_deref(),
            Some(word)
        );
        assert_eq!(
            s.pending_learning()
                .iter()
                .map(|w| w.text.as_str())
                .collect::<String>(),
            word
        );
    }
}

#[test]
fn isolated_vowels_and_a_doubled_ending_still_offer_a_repair() {
    for (raw, word) in [
        ("jintianezaoshang", "今天早上"),
        ("jintianozaoshang", "今天早上"),
        ("jintianazaoshang", "今天早上"),
        ("womengongzuoo", "我们工作"),
        ("nihaoshijiee", "你好世界"),
    ] {
        let mut s = PinyinSession::new().unwrap();
        s.set_ranking_snapshot(std::sync::Arc::new(Default::default()));
        type_text(&mut s, raw);
        assert!(
            s.candidates_on_current_page()
                .iter()
                .any(|c| c.text == word && c.is_spelling()),
            "{raw}"
        );
    }
}

#[test]
fn intact_time_clauses_do_not_propose_different_two_word_sentences() {
    for raw in [
        "zhoumodetianqihenhao",
        "zhoumodeanpai",
        "zhoumodejihua",
        "taxiangmaiyibuxinshouji",
        "qingbangwoqueren",
        "qingbang'o'queren",
        "woxiang'ai'yibushouji",
        "laoshizhengzaibangongshi",
        "tongxuezhengzaitushuguan",
        "laoshihoutianquxuexiao",
        "pengyoujintianlaiwojia",
        "qlaoshizhengzaibangongshii",
        "pengyou'ingtianlaiwojia",
    ] {
        let mut s = PinyinSession::new().unwrap();
        s.set_ranking_snapshot(std::sync::Arc::new(Default::default()));
        type_text(&mut s, raw);
        assert!(
            s.candidates().iter().all(|c| !c.is_spelling()),
            "{raw}: {:?}",
            s.candidates_on_current_page()
        );
    }
}

#[test]
fn longer_words_keep_valid_input_and_explicit_syllables_intact() {
    for raw in [
        "xianzaizainalishangban",
        "xuerunishuixingzhou",
        "woxiangmaiyibuxinshouji",
        "xue'runishquixingzhou",
    ] {
        let mut s = PinyinSession::new().unwrap();
        s.set_ranking_snapshot(std::sync::Arc::new(Default::default()));
        type_text(&mut s, raw);
        assert!(
            s.candidates().iter().all(|c| !c.is_spelling()),
            "{raw}: {:?}",
            s.candidates_on_current_page()
        );
        assert_eq!(s.commit_raw().commit.as_deref(), Some(raw));
    }
}

#[test]
fn correct_words_and_multiple_edits_do_not_invent_a_composed_repair() {
    let mut short = PinyinSession::from_lexicon_tsv(
        "ni\t你\t100\nhao\t好\t100\nni'he\t你和\t100\no\t哦\t100",
        9,
    )
    .unwrap();
    type_text(&mut short, "nihao");
    for page in 0..short.page_count() {
        assert!(short
            .candidates_on_current_page()
            .iter()
            .all(|c| c.text != "你和哦"));
        if page + 1 < short.page_count() {
            short.next_page().unwrap();
        }
    }
    for raw in [
        "jintianzaoshang",
        "womenxuexi",
        "jintainzaosahng",
        "jintian'zaoshang",
    ] {
        let mut s = PinyinSession::from_lexicon_tsv(WORDS, 9).unwrap();
        type_text(&mut s, raw);
        for page in 0..s.page_count() {
            assert!(
                s.candidates_on_current_page()
                    .iter()
                    .all(|c| !c.is_spelling()),
                "{raw}"
            );
            if page + 1 < s.page_count() {
                s.next_page().unwrap();
            }
        }
    }
}
