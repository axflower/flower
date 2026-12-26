//! Fixed, manually authored public diagnostic sentences; no user documents.
#[path = "../src/ai/inference.rs"]
#[allow(dead_code)]
mod inference;

// Frozen before inference. Each source/gold pair has equal Han-character length.
// Categories deliberately include homophones, semantics, two errors and an
// ordinary built-in first-candidate ambiguity. Gold is editorial, not model output.
const CASES: &[(&str, &str, &str)] = &[
    ("homophone", "这个问题很容意解决", "这个问题很容易解决"),
    ("homophone", "我希忘大家身体健康", "我希望大家身体健康"),
    ("homophone", "我非常感榭你的帮助", "我非常感谢你的帮助"),
    ("homophone", "今天新情很好", "今天心情很好"),
    ("homophone", "我们明天在见", "我们明天再见"),
    ("homophone", "祝你生日快了", "祝你生日快乐"),
    ("builtin", "请问现在那里上班", "请问现在哪里上班"),
    ("homophone", "这个方法非常有拥", "这个方法非常有用"),
    ("homophone", "我已经知到答案", "我已经知道答案"),
    ("homophone", "请你把文件发给窝", "请你把文件发给我"),
    ("semantic", "我们应该保护环镜", "我们应该保护环境"),
    ("semantic", "他正在认真学刁", "他正在认真学习"),
    ("semantic", "这个消息令人振愤", "这个消息令人振奋"),
    ("semantic", "他提出了宝贵意建", "他提出了宝贵意见"),
    ("semantic", "我们必须遵守记律", "我们必须遵守纪律"),
    ("semantic", "请大家保持安净", "请大家保持安静"),
    ("semantic", "他取得了优异成积", "他取得了优异成绩"),
    ("semantic", "我们需要提高效绿", "我们需要提高效率"),
    ("two", "少先队员因该为老人让坐", "少先队员应该为老人让座"),
    ("two", "我希忘大家身体建康", "我希望大家身体健康"),
    ("two", "这个问提很容意解决", "这个问题很容易解决"),
    ("two", "我非常感榭你的帮住", "我非常感谢你的帮助"),
    ("two", "我们明天在去医完", "我们明天再去医院"),
    ("semantic", "大家要珍惜宝贵时问", "大家要珍惜宝贵时间"),
];

// Separate everyday and office examples, selected before evaluating
// sentence boundaries. Keep misses visible instead of fitting every phrase.
const EXTRA_TYPOS: &[(&str, &str)] = &[
    ("请你仔细检察", "请你仔细检查"),
    ("明天早点休息巴", "明天早点休息吧"),
    ("我们已经到打目的地", "我们已经到达目的地"),
    ("我会准时参家", "我会准时参加"),
    ("请大家注意安权", "请大家注意安全"),
    ("祝大家工作顺力", "祝大家工作顺利"),
    ("请把这件事告诉她门", "请把这件事告诉她们"),
    ("我们今天一起吃反", "我们今天一起吃饭"),
    ("我明天去图书管", "我明天去图书馆"),
    ("今天的会议取笑了", "今天的会议取消了"),
    ("谢谢你的关新", "谢谢你的关心"),
    ("我会继续努里", "我会继续努力"),
    ("请把门关上巴", "请把门关上吧"),
    ("已经收到你的消习", "已经收到你的消息"),
    ("我们已经做好准被", "我们已经做好准备"),
    ("请你尽快回付", "请你尽快回复"),
    ("明天早上八点集和", "明天早上八点集合"),
    ("我刚刚给你打了电化", "我刚刚给你打了电话"),
    ("这个问题有点复砸", "这个问题有点复杂"),
    ("他认真完成了作页", "他认真完成了作业"),
    ("这里的空气很清心", "这里的空气很清新"),
    ("我们需要更多时坚", "我们需要更多时间"),
    ("请大家排队等侯", "请大家排队等候"),
    ("老师正在批改试眷", "老师正在批改试卷"),
];
const EXTRA_CONTROLS: &[&str] = &[
    "书包里还有一本",
    "北京今天下雨了",
    "请问你是哪里人",
    "你在那里等我",
    "好的明天见",
    "他今天心情很好",
    "她今天心情很好",
    "它今天心情很好",
    "你先看一下",
    "那个地方很安静",
    "老师明天会来吗",
    "好的那我先走了",
    "我知道这件事",
    "王老师已经到了",
    "我们选择在这里见面",
    "今天是星期三",
    "一共需要三百元",
    "订单已经取消了",
    "周三需要重新排班",
    "谢谢大家的支持",
    "你说的是哪一位",
    "我在这里等你",
    "这个活动在周五",
    "你能不能告诉我",
    "他们选在这里上班",
    "新的词库已经更新",
    "我们不是一个班",
    "你要不要先回来",
    "这个字读作乐",
    "输入法里有个词",
    "欢迎使用花朵输入法",
    "这个方法非常实用",
    "请把合同发给我",
    "我已经准备好了",
    "会议链接稍后发",
    "正在帮你处理",
    "我们约好下次再见",
    "哪里不用排队",
    "一天只有二十四小时",
    "这个方法应该可以",
    "我叫王晓明",
    "今晚吃番茄炒蛋",
    "他说问题不大",
    "我知道他去了哪里",
    "她已经通过考试",
    "请问这个怎么用",
    "今天讨论的是",
    "请大家把意见发给",
    "文件夹里的内容",
    "麻烦你稍等片刻",
];

#[test]
#[ignore = "diagnostic only; requires FLOWER_AI_TEST_BUNDLE; never downloads assets"]
fn office_and_daily_corrections() {
    let bundle = std::env::var_os("FLOWER_AI_TEST_BUNDLE").expect("explicit fixed bundle");
    let mut model = inference::Corrector::load(std::path::Path::new(&bundle)).unwrap();
    let (mut hit, mut wrong, mut false_positive) = (0, 0, 0);
    for &(input, gold) in EXTRA_TYPOS {
        assert_eq!(input.chars().count(), gold.chars().count());
        assert_ne!(input, gold);
        let result = model.correct(input).unwrap();
        println!("extra_error\t{input}\t{gold}\t{result:?}");
        if let Some(s) = result {
            if s == gold {
                hit += 1;
            } else {
                wrong += 1;
            }
        }
    }
    for input in EXTRA_TYPOS
        .iter()
        .map(|p| p.1)
        .chain(EXTRA_CONTROLS.iter().copied())
    {
        let result = model.correct(input).unwrap();
        println!("extra_control\t{input}\t{result:?}");
        false_positive += usize::from(result.is_some());
    }
    println!(
        "summary errors={} controls={} gold_hit={hit} wrong={wrong} false_positive={false_positive}",
        EXTRA_TYPOS.len(), EXTRA_TYPOS.len()+EXTRA_CONTROLS.len()
    );
}

#[test]
#[ignore = "requires FLOWER_AI_TEST_BUNDLE; never downloads assets"]
fn sentence_review_is_local_and_preserves_controls() {
    use flower::ai::{valid_response, Request};
    let bundle = std::env::var_os("FLOWER_AI_TEST_BUNDLE").expect("explicit fixed bundle");
    let mut model = inference::Corrector::load(std::path::Path::new(&bundle)).unwrap();
    for (input, expected) in [
        ("我们应该保护环镜", Some("我们应该保护环境")),
        ("我们今天一起吃反", Some("我们今天一起吃饭")),
        ("我们已经做好准被", Some("我们已经做好准备")),
        ("我希忘大家身体建康", Some("我希望大家身体健康")),
        ("我们今天一起吃饭", None),
        ("请大家注意安全", None),
        ("他今天心情很好", None),
        ("我们应该保护环境", None),
        ("一共需要三百元", None),
    ] {
        let request = Request {
            text: input.into(),
            raw: String::new(),
            reading: String::new(),
            id: 1,
        };
        let response = model.correct_request(&request).unwrap();
        assert!(valid_response(&request, &response));
        assert_eq!(response.corrected.as_deref(), expected, "{input}");
        assert!(response.reading.is_empty());
    }
}

#[test]
#[ignore = "diagnostic only; requires FLOWER_AI_TEST_BUNDLE; never downloads assets"]
fn fixed_quality_baseline() {
    let bundle = std::env::var_os("FLOWER_AI_TEST_BUNDLE").expect("explicit fixed bundle");
    let start = std::time::Instant::now();
    let mut model = inference::Corrector::load(std::path::Path::new(&bundle)).unwrap();
    println!("load_ms={:.3}", start.elapsed().as_secs_f64() * 1000.0);
    let (mut hit, mut partial, mut missed, mut wrong, mut false_positive) = (0, 0, 0, 0, 0);
    for &(category, source, gold) in CASES {
        assert_ne!(source, gold);
        assert_eq!(source.chars().count(), gold.chars().count());
        for (kind, input) in [("error", source), ("control", gold)] {
            let start = std::time::Instant::now();
            let result = model.correct(input).unwrap();
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            if kind == "error" {
                match result.as_deref() {
                    Some(s) if s == gold => hit += 1,
                    None => missed += 1,
                    Some(s) if only_gold_changes(input, s, gold) => partial += 1,
                    Some(_) => wrong += 1,
                }
            } else if result.is_some() {
                false_positive += 1;
            }
            println!("{kind}\t{category}\t{input}\t{gold}\t{result:?}\t{ms:.3}ms");
        }
    }
    println!(
        "summary errors={} controls={} gold_hit={hit} partial={partial} missed={missed} wrong={wrong} false_positive={false_positive}",
        CASES.len(), CASES.len()
    );
}

// Partial means at least one edit, all edits agree with the human gold, and
// at least one original error remains. Counts are diagnostic, never locked.
fn only_gold_changes(source: &str, output: &str, gold: &str) -> bool {
    output != source
        && output != gold
        && output.chars().count() == source.chars().count()
        && source
            .chars()
            .zip(output.chars())
            .zip(gold.chars())
            .all(|((s, o), g)| o == s || o == g)
}

#[test]
#[ignore = "strict real model regression; requires FLOWER_AI_TEST_BUNDLE; never downloads assets"]
fn high_confidence_edit_survives_without_lowering_thresholds() {
    let bundle = std::env::var_os("FLOWER_AI_TEST_BUNDLE").expect("explicit fixed bundle");
    let mut model = inference::Corrector::load(std::path::Path::new(&bundle)).unwrap();
    let source = "他取得了优异成积";
    let gold = "他取得了优异成绩";
    let corrected = model.correct(source).unwrap();
    assert_eq!(corrected.as_deref(), Some(gold));
    println!("strict\t{source}\t{corrected:?}");
    for control in [gold, "他正在认真学习", "他提出了宝贵意见"] {
        let result = model.correct(control).unwrap();
        assert_eq!(result, None, "correct control {control}");
        println!("strict_control\t{control}\t{result:?}");
    }
}

#[test]
#[ignore = "real builtin chain; requires FLOWER_AI_TEST_BUNDLE; never downloads assets"]
fn builtin_quality_examples() {
    use flower::engine::{EngineRouter, Key, KeyEvent};
    let bundle = std::env::var_os("FLOWER_AI_TEST_BUNDLE").expect("explicit fixed bundle");
    let mut model = inference::Corrector::load(std::path::Path::new(&bundle)).unwrap();
    for (raw, source, gold) in [
        (
            "qingwenxianzainalishangban",
            "请问现在那里上班",
            "请问现在哪里上班",
        ),
        (
            "qingwennixianzainalishangban",
            "请问你现在那里上班",
            "请问你现在哪里上班",
        ),
        (
            "qingwenninxianzainalishangban",
            "请问您现在那里上班",
            "请问您现在哪里上班",
        ),
        ("zhunishengrikuaile", "住你生日快乐", "祝你生日快乐"),
        ("zhuninshengrikuaile", "住您生日快乐", "祝您生日快乐"),
        ("zhunishentijiankang", "住你身体健康", "祝你身体健康"),
        ("zhuninshentijiankang", "住您身体健康", "祝您身体健康"),
        ("zhunitiantiankaixin", "住你天天开心", "祝你天天开心"),
        ("zhunixinniankuaile", "住你新年快乐", "祝你新年快乐"),
        ("zhuningongzuoshunli", "住您工作顺利", "祝您工作顺利"),
    ] {
        let mut router = EngineRouter::new().unwrap();
        for c in raw.chars() {
            router.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
        }
        let input = router.ai_input().expect("eligible builtin first candidate");
        // Keep the original error as an independent real model fixture even
        // when the dictionary now gets the greeting right on its own.
        let corrected = model.correct(source).unwrap();
        assert_eq!(corrected.as_deref(), Some(gold), "{raw}");
        assert_eq!(model.correct(gold).unwrap(), None, "correct control {gold}");
        if raw.starts_with("zhu") {
            assert_eq!(input.source, gold, "{raw}");
            let first = &router.session().candidates_on_current_page()[0];
            assert_eq!(first.text, gold);
            assert!(!first.is_ai());
            assert_eq!(
                router.select_candidate(0).unwrap().commit.as_deref(),
                Some(gold)
            );
            continue;
        }
        assert_eq!(input.source, source, "{raw}");
        let update = router
            .apply_ai_candidate(&input, gold)
            .expect("AI candidate");
        assert!(update
            .candidates
            .iter()
            .any(|c| c.is_ai() && c.text == gold));
        assert_eq!(
            router.select_candidate(1).unwrap().commit.as_deref(),
            Some(gold)
        );
        assert!(router.pending_learning().is_empty());
        assert!(router.pending_promotions().is_empty());
        println!("builtin\t{raw}\t{source}\t{gold}\tinserted=true\tcontrol=None");
    }
}
