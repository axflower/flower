//! Bounded word graph: exact results stay complete, composed alternatives are Top-K.
use super::{ranking::EdgeRanking, Candidate, LearningEvent, Lexicon, RankingSnapshot};
use std::collections::HashSet;
use std::sync::Arc;

const BEAM: usize = 8;
const EDGE_ALTERNATIVES: usize = 4;
const MIXED_DECODE_BUDGET: usize = 16384;
// Weights are lexical weights, not normalized probabilities. Charge each word
// transition in the combined score so repeated high-weight single characters
// cannot win merely by accumulating independent unigram rewards. This is a
// finite cost, never a lexicographic preference for fewer words.
const RANKED_WORD_COST: i64 = 1024;
// An initial supplies less evidence than a fully typed syllable. Apply the
// extra cost consistently to both edges and standalone candidates; otherwise
// a high-weight word such as di'er can reinterpret a typed de as d + e.
const INITIAL_COST: i64 = 512;
const RANKED_ABBREVIATION_COST: i64 = 512;
// A subtitle count attests a word, not every combination of it with its
// neighbors. Charge the extra boundary so frequency cannot accumulate freely
// across common but unrelated words. An exact word has no such boundary.
const SPOKEN_BOUNDARY_COST: i64 = 2 * super::spoken_ranking::MAX_BONUS as i64;
const SPOKEN_ABBREVIATION_COST: i64 = 384;

// Selecting the split word itself is the only evidence that outranks an
// unsplit syllable. A single accidental choice must not, so the override needs
// a small but clearly deliberate number of explicit selections.
const UNSPLIT_LEARNING_OVERRIDE_COUNT: u32 = 3;

// One syllable is typed either as its single character or as the split word
// that shares the keystrokes (dian / di'an). Single characters carry a bucketed
// base-lexicon weight, split words a merged phrase count, so the two scales are
// not directly comparable. On the builtin data 线 323 × 8 ≈ 西安 2576: a
// subtitle phrase count is worth about one eighth of a single-character bucket.
const SPLIT_WORD_WEIGHT_SCALE: u32 = 8;

// A split word only rereads one syllable as two characters, so it competes with
// the syllable's characters only when the phrase tables themselves vouch for it:
// 西安 2576, 提案 2882, 图案 5932, 你啊 8086 and 余额 2556 pass, while the
// place-name and combination entries 苏安 641, 除按 337, 骑岸 257 and 堤岸 136
// stay behind every character of their syllable. On the builtin data the
// everyday phrase tables give a genuine two-syllable word at least a few
// thousand, and the junk pairs stay below one thousand.
const SPLIT_WORD_PROMOTION_FLOOR: u32 = 1000;

// A verb may be far below the per-syllable beam. Match both words before
// pruning, using only full readings backed by the active dictionary.
type Word = (&'static str, &'static str);
const WISHES: &[Word] = &[
    ("gong'zuo'shun'li", "工作顺利"),
    ("shen'ti'jian'kang", "身体健康"),
    ("yi'qie'shun'li", "一切顺利"),
    ("zhou'mo'yu'kuai", "周末愉快"),
    ("xin'nian'kuai'le", "新年快乐"),
];

// Courtesy phrases need the same early beam rescue as verbs. Their endings
// are ordinary nouns and clauses, not restricted verb objects.
const COURTESY: &[(Word, &[Word])] = &[
    (("zhu", "祝"), WISHES),
    (("zhu'ni", "祝你"), WISHES),
    (("zhu'nin", "祝您"), WISHES),
    (
        ("qing'cha'shou", "请查收"),
        &[
            ("fu'jian", "附件"),
            ("you'jian", "邮件"),
            ("wen'jian", "文件"),
        ],
    ),
    (
        ("qing'que'ren", "请确认"),
        &[
            ("shou'dao", "收到"),
            ("shi'jian", "时间"),
            ("di'zhi", "地址"),
        ],
    ),
];

const OBJECTS: &[(Word, &[Word])] = &[
    (
        ("jian", "捡"),
        &[
            ("qiu", "球"),
            ("wang'qiu", "网球"),
            ("lan'qiu", "篮球"),
            ("zu'qiu", "足球"),
            ("ping'pang'qiu", "乒乓球"),
            ("yu'mao'qiu", "羽毛球"),
            ("pai'qiu", "排球"),
            ("pi'qiu", "皮球"),
            ("bang'qiu", "棒球"),
            ("qiu'pai", "球拍"),
            ("wang'qiu'pai", "网球拍"),
            ("gang'bi", "钢笔"),
            ("qian'bi", "铅笔"),
            ("xiang'pi", "橡皮"),
            ("ying'bi", "硬币"),
            ("er'ji", "耳机"),
            ("wan'ju", "玩具"),
            ("kou'hong", "口红"),
            ("kou'zhao", "口罩"),
            ("zhi'pian", "纸片"),
            ("yao'shi", "钥匙"),
            ("qian'bao", "钱包"),
            ("ping'zi", "瓶子"),
            ("shi'tou", "石头"),
            ("la'ji", "垃圾"),
            ("shou'ji", "手机"),
            ("dong'xi", "东西"),
            ("shu'ye", "树叶"),
            ("zhi'xie", "纸屑"),
            ("bei'ke", "贝壳"),
        ],
    ),
    (
        ("jian", "剪"),
        &[
            ("tou'fa", "头发"),
            ("zhi'jia", "指甲"),
            ("liu'hai", "刘海"),
            ("shu'zhi", "树枝"),
            ("hua'zhi", "花枝"),
            ("zhi'pian", "纸片"),
            ("shi'pin", "视频"),
        ],
    ),
    (
        ("jian", "见"),
        &[
            ("ke'hu", "客户"),
            ("peng'you", "朋友"),
            ("jia'zhang", "家长"),
            ("tong'shi", "同事"),
        ],
    ),
    (
        ("jian", "建"),
        &[
            ("wang'zhan", "网站"),
            ("fang'zi", "房子"),
            ("shu'ju'ku", "数据库"),
            ("biao'ge", "表格"),
            ("wang'qiu'chang", "网球场"),
            ("lan'qiu'chang", "篮球场"),
            ("zu'qiu'chang", "足球场"),
            ("you'yong'chi", "游泳池"),
        ],
    ),
    (
        ("dai", "戴"),
        &[
            ("mao'zi", "帽子"),
            ("yan'jing", "眼镜"),
            ("shou'biao", "手表"),
            ("kou'zhao", "口罩"),
            ("er'ji", "耳机"),
            ("tou'kui", "头盔"),
            ("shou'tao", "手套"),
            ("er'shi", "耳饰"),
        ],
    ),
    (
        ("dai", "带"),
        &[
            ("yu'san", "雨伞"),
            ("yao'shi", "钥匙"),
            ("hai'zi", "孩子"),
            ("xing'li", "行李"),
        ],
    ),
    (
        ("qu", "去"),
        &[
            ("gong'si", "公司"),
            ("xue'xiao", "学校"),
            ("tu'shu'guan", "图书馆"),
            ("shi'chang", "市场"),
            ("wang'qiu'chang", "网球场"),
            ("lan'qiu'chang", "篮球场"),
            ("zu'qiu'chang", "足球场"),
            ("you'yong'chi", "游泳池"),
            ("yi'yuan", "医院"),
            ("jiu'dian", "酒店"),
        ],
    ),
    (
        ("qu", "取"),
        &[
            ("kuai'di", "快递"),
            ("bao'guo", "包裹"),
            ("xing'li", "行李"),
            ("wai'mai", "外卖"),
        ],
    ),
    (
        ("chuan", "穿"),
        &[
            ("yi'fu", "衣服"),
            ("xie'zi", "鞋子"),
            ("wa'zi", "袜子"),
            ("wai'tao", "外套"),
        ],
    ),
    (
        ("da", "打"),
        &[
            ("dian'hua", "电话"),
            ("qiu", "球"),
            ("wang'qiu", "网球"),
            ("lan'qiu", "篮球"),
            ("pai'qiu", "排球"),
            ("yu'mao'qiu", "羽毛球"),
            ("ping'pang'qiu", "乒乓球"),
            ("bang'qiu", "棒球"),
            ("pu'ke", "扑克"),
            ("che", "车"),
            ("you'xi", "游戏"),
            ("zi", "字"),
            ("zhao'hu", "招呼"),
        ],
    ),
    (
        ("kan", "看"),
        &[
            ("dian'ying", "电影"),
            ("dian'shi", "电视"),
            ("shu", "书"),
            ("bing", "病"),
            ("yi'sheng", "医生"),
            ("shou'ji", "手机"),
            ("dian'nao", "电脑"),
            ("shi'pin", "视频"),
            ("wang'zhan", "网站"),
            ("qiu", "球"),
            ("bao'zhi", "报纸"),
        ],
    ),
    (
        ("ting", "听"),
        &[
            ("yin'yue", "音乐"),
            ("ge", "歌"),
            ("ke", "课"),
            ("guang'bo", "广播"),
        ],
    ),
    (
        ("chi", "吃"),
        &[
            ("fan", "饭"),
            ("zao'fan", "早饭"),
            ("wu'fan", "午饭"),
            ("wan'fan", "晚饭"),
            ("xi'gua", "西瓜"),
            ("shui'guo", "水果"),
            ("dong'xi", "东西"),
            ("huo'guo", "火锅"),
            ("yao", "药"),
        ],
    ),
    (
        ("he", "喝"),
        &[
            ("shui", "水"),
            ("cha", "茶"),
            ("ka'fei", "咖啡"),
            ("jiu", "酒"),
            ("pi'jiu", "啤酒"),
        ],
    ),
    (
        ("mai", "买"),
        &[
            ("cai", "菜"),
            ("dong'xi", "东西"),
            ("yi'fu", "衣服"),
            ("xie'zi", "鞋子"),
            ("piao", "票"),
            ("shui'guo", "水果"),
            ("xi'gua", "西瓜"),
            ("shu", "书"),
            ("shou'ji", "手机"),
            ("dian'nao", "电脑"),
            ("fang'zi", "房子"),
            ("wan'ju", "玩具"),
            ("kou'hong", "口红"),
            ("qiu'pai", "球拍"),
            ("wang'qiu'pai", "网球拍"),
            ("che", "车"),
            ("ji'piao", "机票"),
        ],
    ),
    (
        ("xie", "写"),
        &[
            ("zi", "字"),
            ("zuo'ye", "作业"),
            ("dai'ma", "代码"),
            ("bao'gao", "报告"),
            ("wen'zhang", "文章"),
        ],
    ),
    (("du", "读"), &[("shu", "书"), ("wen'zhang", "文章")]),
    (("xue", "学"), &[("ying'yu", "英语"), ("che", "车")]),
    (
        ("zuo", "做"),
        &[
            ("fan", "饭"),
            ("cai", "菜"),
            ("zuo'ye", "作业"),
            ("yun'dong", "运动"),
            ("gong'zuo", "工作"),
            ("jia'wu", "家务"),
        ],
    ),
    (
        ("xi", "洗"),
        &[
            ("zao", "澡"),
            ("shou", "手"),
            ("yi'fu", "衣服"),
            ("tou'fa", "头发"),
            ("che", "车"),
        ],
    ),
    (
        ("kai", "开"),
        &[
            ("che", "车"),
            ("hui", "会"),
            ("men", "门"),
            ("kong'tiao", "空调"),
            ("qi'che", "汽车"),
        ],
    ),
    (
        ("song", "送"),
        &[
            ("li'wu", "礼物"),
            ("hai'zi", "孩子"),
            ("kuai'di", "快递"),
            ("wai'mai", "外卖"),
        ],
    ),
    (
        ("na", "拿"),
        &[
            ("kuai'di", "快递"),
            ("yu'san", "雨伞"),
            ("dong'xi", "东西"),
            ("shou'ji", "手机"),
            ("yao", "药"),
        ],
    ),
    (
        ("zhao", "找"),
        &[
            ("ren", "人"),
            ("gong'zuo", "工作"),
            ("fang'zi", "房子"),
            ("dong'xi", "东西"),
            ("peng'you", "朋友"),
        ],
    ),
    (("shuo", "说"), &[("hua", "话"), ("gu'shi", "故事")]),
    (("wen", "问"), &[("wen'ti", "问题"), ("lu", "路")]),
    (("zhu", "住"), &[("jiu'dian", "酒店"), ("fang'zi", "房子")]),
    (("dian", "点"), &[("cai", "菜"), ("wai'mai", "外卖")]),
    (("ti", "踢"), &[("qiu", "球"), ("zu'qiu", "足球")]),
    (("chang", "唱"), &[("ge", "歌")]),
    (
        ("yang", "养"),
        &[("mao", "猫"), ("gou", "狗"), ("yu", "鱼")],
    ),
    (("qie", "切"), &[("shui'guo", "水果"), ("cai", "菜")]),
    (("fa", "发"), &[("xiao'xi", "消息")]),
    (("shou", "收"), &[("kuai'di", "快递")]),
    (("ji", "寄"), &[("kuai'di", "快递")]),
    (
        ("xiu", "修"),
        &[("dian'nao", "电脑"), ("che", "车"), ("shou'ji", "手机")],
    ),
    (("huan", "换"), &[("shou'ji", "手机")]),
    (("reng", "扔"), &[("la'ji", "垃圾")]),
    (("mo", "摸"), &[("yu", "鱼")]),
    (("wan", "玩"), &[("you'xi", "游戏")]),
    (("qi", "骑"), &[("che", "车")]),
    (("zuo", "坐"), &[("che", "车"), ("di'tie", "地铁")]),
    (("deng'dai", "等待"), &[("yan'shou", "验收")]),
];

fn strip_reading<'a>(mut raw: &'a str, reading: &str) -> Option<&'a str> {
    if raw.as_bytes().first() != reading.as_bytes().first() {
        return None;
    }
    for syllable in reading.split('\'') {
        let rest = raw.strip_prefix(syllable)?;
        raw = rest.strip_prefix('\'').unwrap_or(rest);
    }
    Some(raw)
}

fn object_edges(raw: &str, mut emit: impl FnMut(Word, Word, usize)) {
    for &(verb, objects) in OBJECTS.iter().chain(COURTESY) {
        let Some(rest) = strip_reading(raw, verb.0) else {
            continue;
        };
        for &object in objects {
            if let Some(tail) = strip_reading(rest, object.0) {
                emit(verb, object, raw.len() - tail.len());
            }
        }
    }
}

fn add_object_edges(lexicon: &Lexicon, raw: &str, start: usize, edges: &mut Vec<Choice>) {
    object_edges(raw, |verb, object, consumed| {
        // Motion verbs also link cities. Inside a sentence keep the previous
        // word boundary (先去 | 学校) and let the normal context model decide.
        if start != 0 && verb.1 == "去" {
            return;
        }
        let (Some(mut left), Some(mut right)) = (
            lexicon.exact_word(verb.0, verb.1),
            lexicon.exact_word(object.0, object.1),
        ) else {
            return;
        };
        left.apply_ranked_base_score(true);
        right.apply_ranked_base_score(true);
        // A recognized pair pays one lexical cost. Context and learning
        // still see both events and are applied by the ordinary graph path.
        left.score += right.score + RANKED_WORD_COST;
        left.candidate.text.push_str(object.1);
        left.candidate.comment.push('\'');
        left.candidate.comment.push_str(object.0);
        left.events.extend(right.events);
        left.consumed = consumed;
        edges.push(left);
    });
}

pub(crate) fn lexical_score(weight: u32, characters: usize) -> i64 {
    let logarithm = 31 - weight.leading_zeros();
    let bucket = 1u64 << logarithm;
    let fraction = (u64::from(weight) - bucket) * 64 / bucket;
    i64::from(logarithm) * 64 + fraction as i64 + characters as i64 * 128 - 720
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Choice {
    pub candidate: Candidate,
    pub consumed: usize,
    pub events: Vec<LearningEvent>,
    pub(crate) score: i64,
    pub(crate) supplemental_score: i64,
    pub(crate) abbreviated: usize,
    // Lexical usage weight of the candidate: a bucketed base count for single
    // characters, a merged phrase count for dictionary words, and zero for a
    // candidate assembled from several events. Single-syllable inputs compare
    // it across both scales, see `favor_unsplit_syllable`.
    pub(crate) weight: u32,
    /// The row came from the emoticon table: it is offered and committed but
    /// never learned, and the session keeps it behind the leading word.
    pub(crate) emoji: bool,
}

impl Choice {
    pub fn word(candidate: Candidate, consumed: usize, weight: u32) -> Self {
        let events = if super::learnable_pair(&candidate.comment, &candidate.text) {
            vec![LearningEvent {
                pinyin: candidate.comment.clone(),
                text: candidate.text.clone(),
            }]
        } else {
            Vec::new()
        };
        let score = lexical_score(weight, candidate.text.chars().count());
        let supplemental_score = score
            - candidate
                .comment
                .split('\'')
                .filter(|s| !s.bytes().any(|c| b"aeiouv".contains(&c)))
                .count() as i64
                * 1024;
        Self {
            candidate,
            consumed,
            events,
            score,
            supplemental_score,
            abbreviated: 0,
            weight,
            emoji: false,
        }
    }

    pub(crate) fn penalize_abbreviations(&mut self) {
        self.score -= self.abbreviated as i64 * INITIAL_COST;
        self.supplemental_score -= self.abbreviated as i64 * INITIAL_COST;
    }

    fn apply_ranked_base_score(&mut self, spoken: bool) {
        let spoken_bonus = if spoken {
            super::spoken_ranking::bonus(&self.candidate.text)
        } else {
            0
        };
        let abbreviation_cost =
            RANKED_ABBREVIATION_COST + if spoken { SPOKEN_ABBREVIATION_COST } else { 0 };
        let short_prior = if spoken {
            match self.candidate.text.as_str() {
                // A calendar period is more frequent than the island in ordinary text.
                "本周" => 512,
                // Common destinations compete with unrelated function words on initials.
                "北京" | "上海" | "广州" | "深圳" if self.abbreviated == 2 => 128,
                // Short forms of given names are often absent from subtitle counts.
                "小宇" | "小杰" | "小明" | "小慧" | "小雅" | "小林" | "小陈" | "小李" | "小王" => {
                    832
                }
                _ => 0,
            }
        } else {
            0
        };
        // Short conversational replies compete with many nouns sharing the
        // same initials. Only add this prior to actual abbreviated readings.
        let reply = if spoken && self.abbreviated > 0 {
            match self.candidate.text.as_str() {
                "好的" | "知道了" | "我等你" | "在干嘛" | "没关系" | "没问题" | "可以啊"
                | "一会儿见" | "待会见" | "收到了" | "有空吗" | "吃饭了没" => 640,
                "谢谢" | "再见" | "晚安" | "早上好" | "不客气" | "不好意思" => 320,
                _ => 0,
            }
        } else {
            0
        };
        self.score = self.supplemental_score + spoken_bonus + reply + short_prior
            - RANKED_WORD_COST
            - self.abbreviated as i64 * abbreviation_cost;
    }
}

#[derive(Clone, Debug)]
struct Path {
    text: String,
    reading: String,
    // Share immutable word events while pruning; materialize only surviving results.
    events: Vec<Arc<[LearningEvent]>>,
    score: i64,
    supplemental_score: i64,
    words: usize,
    abbreviated: usize,
}

fn trim(paths: &mut Vec<Path>) {
    paths.sort_by(|a, b| {
        a.abbreviated
            .cmp(&b.abbreviated)
            .then_with(|| a.words.cmp(&b.words))
            .then_with(|| b.score.cmp(&a.score))
            .then_with(|| a.text.cmp(&b.text))
            .then_with(|| a.reading.cmp(&b.reading))
    });
    let mut seen = HashSet::new();
    paths.retain(|path| seen.insert(path.text.clone()));
    paths.truncate(BEAM);
}

pub(crate) fn decode(lexicon: &Lexicon, raw: &str) -> Vec<Choice> {
    decode_with_budget(lexicon, raw, &mut 0, MIXED_DECODE_BUDGET)
}

pub(crate) fn decode_ranked(
    lexicon: &Lexicon,
    raw: &str,
    snapshot: &RankingSnapshot,
    prefix: &str,
) -> Vec<Choice> {
    decode_ranked_lanes(
        lexicon,
        raw,
        &mut 0,
        MIXED_DECODE_BUDGET,
        false,
        Some((snapshot, prefix)),
        None,
    )
}

// A session owns one immutable dictionary. Store only paths crossing the
// first unresolved syllable, never a history of preceding compositions.
#[derive(Clone, Debug, Default)]
pub(super) struct DecodeCache(Option<Arc<Frontier>>);

#[derive(Debug)]
struct Frontier {
    raw: String,
    prefix: Option<String>,
    start: usize,
    expanded: usize,
    paths: Vec<Vec<Path>>,
    supplemental: Vec<Vec<Path>>,
}

impl DecodeCache {
    pub(super) fn decode(
        &mut self,
        lexicon: &Lexicon,
        raw: &str,
        ranking: Option<(&RankingSnapshot, &str)>,
    ) -> Vec<Choice> {
        if raw.len() < 5 || raw.contains('\'') {
            self.0 = None;
            return match ranking {
                Some((snapshot, prefix)) => decode_ranked(lexicon, raw, snapshot, prefix),
                None => decode(lexicon, raw),
            };
        }
        decode_ranked_lanes(
            lexicon,
            raw,
            &mut 0,
            MIXED_DECODE_BUDGET,
            ranking.is_none(),
            ranking,
            Some(self),
        )
    }
}

fn is_object_pair(left: &LearningEvent, right: &LearningEvent) -> bool {
    OBJECTS.iter().chain(COURTESY).any(|&(verb, objects)| {
        verb == (left.pinyin.as_str(), left.text.as_str())
            && objects.contains(&(right.pinyin.as_str(), right.text.as_str()))
    })
}

fn subject(text: &str) -> bool {
    matches!(
        text,
        "我" | "你" | "他" | "她" | "我们" | "你们" | "他们" | "她们"
    )
}

fn final_particle(text: &str) -> bool {
    matches!(
        text,
        "吧" | "吗" | "呢" | "了" | "呀" | "啊" | "哦" | "噢" | "喔" | "嘛" | "啦"
    )
}

/// Whether the verb of a curated verb-object pair sits at the end of the left
/// text. A compound left word still carries its verb: 先去 | 公司.
pub(super) fn object_pair_suffix(left_text: &str, pinyin: &str, text: &str) -> bool {
    OBJECTS
        .iter()
        .chain(COURTESY)
        .any(|&(verb, objects)| left_text.ends_with(verb.1) && objects.contains(&(pinyin, text)))
}

/// A frequent character on either side of a word is not evidence that the
/// two belong together. Evaluate only surviving paths, outside the cached beam.
/// Personal history never attests a boundary: only the curated verb-object
/// table, the hard-coded collocation rules and the glasses rule do.
fn pair_evidence(left: &LearningEvent, right: &LearningEvent) -> bool {
    is_object_pair(left, right)
        // The verb may sit at the end of a longer left event: 先去 | 公司.
        || object_pair_suffix(&left.text, &right.pinyin, &right.text)
        || super::ranking::phrase_rule(&left.text, &right.text)
        // A locative complement: 悬在 | 那里上班.
        || (left.text.ends_with('在')
            && ["这里", "那里", "哪里", "这儿", "那儿", "哪儿"]
                .iter()
                .any(|place| {
                    right.text.starts_with(place)
                        || right
                            .text
                            .strip_prefix('在')
                            .is_some_and(|rest| rest.starts_with(place))
                }))
        // Carrying and wearing glasses are both ordinary, with different priors.
        || (left.text == "带"
            && left.pinyin == "dai"
            && right.text == "眼镜"
            && right.pinyin == "yan'jing")
}

/// An adjacent pair inside a multi-event candidate is acceptable unless the
/// left event is a single character and the right event is a curated action
/// object. A one-character verb in front of an object needs either the curated
/// verb-object pair or another context rule: 听 | 网球 and 吃 | 网球 are
/// grammatically possible but nobody ever types them. A longer left event
/// (明天 | 工作) is a phrase of its own and stays under `sentence_shaped`; so do
/// nouns the table does not treat as objects. This is the composition-side
/// twin of the link predicate in decision three.
fn pair_supported(left: &LearningEvent, right: &LearningEvent) -> bool {
    pair_evidence(left, right)
        || !(left.text.chars().count() == 1
            && object_word(right.pinyin.as_str(), right.text.as_str()))
}

fn pairs_supported(events: &[LearningEvent]) -> bool {
    events
        .windows(2)
        .all(|pair| pair_supported(&pair[0], &pair[1]))
}

/// A sentence opens with a person, a demonstrative, a time expression or a
/// degree/connective adverb. Two long dictionary words alone are not a
/// sentence: 除按 | 妄求 and 穿靴 | 西岙 are dictionary words too, but nobody
/// writes them together, while 比较 | 靠后 and 我要 | 买菜 do open a phrase.
fn sentence_opener(text: &str) -> bool {
    // A whole event may absorb a subject and a time word (我明天 | 去医院)
    // or a polite request (请帮我 | 确认). Keep unrelated nouns out.
    if super::ranking::subject_time(text)
        || matches!(text, "请帮" | "请帮我" | "请问" | "请问你" | "请问您")
    {
        return true;
    }
    [
        "我",
        "你",
        "他",
        "她",
        "它",
        "咱",
        "大家",
        "自己",
        "这",
        "那",
        "哪",
        "谁",
        "今天",
        "明天",
        "昨天",
        "本周",
        "上周",
        "下周",
        "这周",
        "晚点",
        "等会",
        "稍等",
        "等一下",
        "马上",
        "立刻",
        "本月",
        "上月",
        "下月",
        "今晚",
        "明晚",
        "昨晚",
        "现在",
        "刚才",
        "早上",
        "上午",
        "中午",
        "下午",
        "晚上",
        "周末",
        "今年",
        "去年",
        "明年",
        "后天",
        "前天",
        "一会儿",
        "待会",
        "等下",
        "回头",
        "比较",
        "非常",
        "特别",
        "已经",
        "一直",
        "一起",
        "可能",
        "应该",
        "一定",
        "但是",
        "因为",
        "所以",
        "如果",
        "虽然",
        "而且",
        "然后",
        "其实",
        "当然",
        "只是",
        "还是",
        "有点",
        "我们",
        "你们",
        "他们",
        "她们",
        "它们",
        "咱们",
    ]
    .iter()
    // A single-character opener is a whole event or a pronoun followed by a
    // function word: 我 | 要 | 买菜 and 我要 | 买菜 open a sentence, while 他见
    // is a dictionary word that must not borrow that shape from "他".
    .any(|lead| {
        if lead.chars().count() == 1 {
            text == *lead
                || text
                    .strip_prefix(lead)
                    .and_then(|rest| rest.chars().next())
                    .is_some_and(|next| {
                        "要想去在来会能应是有没不也很都就还再先给帮跟和让把被个里样边时次些晚早上中下"
                            .contains(next)
                    })
        } else {
            text.starts_with(lead)
        }
    })
}

/// A reading reads like a sentence when it has three or more events, opens
/// with a person, a time expression or an adverb, or carries real pair
/// evidence. Two long dictionary words alone are not a sentence: 除按 | 妄求
/// and 穿靴 | 西岙 are dictionary words too, but nobody writes them together,
/// while 比较 | 靠后, 我要 | 买菜 and 悬在 | 那里 | 上班 are sentences.
///
/// A closing particle is deliberately not a shape of its own here: the
/// neighbor has to attest it, which `closes_with_word` decides, so 工作 | 哦
/// still closes while 词库 | 罢 | 哦 stops buying a sentence from its last
/// character. Length alone stays because a repaired reading of a real idiom
/// is spelled out word by word (学 | 如 | 逆水行舟).
fn sentence_shaped(events: &[LearningEvent]) -> bool {
    events.len() >= 3
        || events
            .first()
            .is_some_and(|first| sentence_opener(&first.text))
        || events
            .windows(2)
            .any(|pair| pair_evidence(&pair[0], &pair[1]))
}

/// A sentence closes on a word, a closing particle, or an attested pair. A
/// multi-event reading that ends on one bare character is a decoding leftover
/// (一万 | 惩处 | 高), so the last syllable is never allowed to stand alone.
/// A closing particle is not a closing on its own either: it attaches to a
/// word, so the event before it must be one (下班 | 吧, 学习 | 哦, 捡网球 | 吧)
/// or attest it through the phrase rules (工作 | 哦). A bare particle after a
/// lone character (词库 | 罢 | 哦) closes nothing.
fn closes_with_word(events: &[LearningEvent]) -> bool {
    let Some(last) = events.last() else {
        return false;
    };
    let before = events.len().checked_sub(2).map(|index| &events[index]);
    last.text.chars().nth(1).is_some()
        || (final_particle(&last.text)
            && before.is_some_and(|prev| {
                pair_evidence(prev, last)
                    || prev.text.chars().nth(1).is_some()
                    || object_word(&last.pinyin, &last.text)
            }))
        // A short verb closes a spoken clause: 晚点 | 回, 一会儿 | 见, while a
        // bare one-character word never does (一万 | 惩处 | 高, 龙 | 缺水). A
        // clause may also end on the time word 后: 在受到 | 伤害 | 后.
        || (last.text.chars().count() == 1
            && last
                .text
                .chars()
                .next()
                .is_some_and(|ch| "回走说来去给买拿做看听写读吃睡送等打找用开到见后".contains(ch)))
        || before.is_some_and(|prev| pair_evidence(prev, last))
}

/// Release evidence that does not depend on learning history: curated
/// verb-object pairs and the hard-coded phrase rules. Used by the composition
/// gate, the learned-link rule and the word-link migration. A saved link only
/// carries the left context text, so verb-object pairs match on its suffix.
pub(crate) fn semantic_boundary(left_text: &str, pinyin: &str, text: &str) -> bool {
    object_pair_suffix(left_text, pinyin, text) || super::ranking::phrase_rule(left_text, text)
}

/// Whether a word is a curated verb-object object. Links that point at one of
/// these from a context that does not attest it can only have come from a
/// refused composition and are dropped by the word-link migration.
pub(crate) fn object_word(pinyin: &str, text: &str) -> bool {
    OBJECTS
        .iter()
        .any(|&(_, objects)| objects.contains(&(pinyin, text)))
}

fn filter_compositions(
    choices: &mut Vec<Choice>,
    len: usize,
    ranking: Option<(&RankingSnapshot, &str)>,
) {
    let empty = RankingSnapshot::default();
    let snapshot = ranking.map_or(&empty, |(s, _)| s);
    // The gate asks about the whole reading instead of every single boundary:
    // no unsupported verb-object boundary, a closing word, and either a
    // sentence-shaped sequence or a two-event phrase. Real sentences mix
    // one-character adverbs, verbs and pronouns with longer words
    // (已 | 完成 | 初稿, 请予以 | 确认, 到楼下 | 给我打电话), so a per-boundary
    // length requirement would delete them, while a bare one-character ending
    // (一万 | 惩处 | 高) is what actually gives a decoding leftover away.
    // An English/Latin dictionary row is a word of its own, never a syllable in
    // a Chinese composition: 金塔 | in is not a phrase anyone types.
    let latin_free = |c: &Choice| !c.events.iter().any(|event| event.text.is_ascii());
    // A whole word is one dictionary row: its single event spells exactly the
    // candidate text, or carries no event at all (Latin rows, emoticons).
    // 金塔 | in has one event only because the Latin word has none, and its text
    // is longer than that event, so it is a composition and must face the gate.
    let whole_word = |c: &Choice| {
        c.events.len() < 2
            && (c.events.is_empty()
                || c.events
                    .first()
                    .is_some_and(|event| event.text == c.candidate.text))
    };
    // A row that mixes Latin letters with Han characters (QQ空间, wifi密码) is a
    // dictionary word, never a composition: chat | 光谱图 is what the initials of
    // "chatgpt" invent, not a phrase anyone types.
    let script_pure = |c: &Choice| {
        let mut latin = false;
        let mut han = false;
        for ch in c.candidate.text.chars() {
            if ch.is_ascii_alphanumeric() {
                latin = true;
            } else if !ch.is_ascii() && ch.is_alphabetic() {
                han = true;
            }
        }
        !(latin && han) || whole_word(c)
    };
    let attested = |c: &Choice| {
        latin_free(c)
            && script_pure(c)
            && pairs_supported(&c.events)
            && closes_with_word(&c.events)
            && sentence_shaped(&c.events)
    };
    let pinned = |c: &Choice| {
        matches!(
            snapshot.preference(&c.candidate),
            Some(super::CandidatePreference::Pin)
        )
    };
    // Sentence-level fallback: one complete multi-event reading of the whole
    // input survives when nothing attested already closes with the same word,
    // so an unattested homophone variant cannot win the fallback slot. Ranked
    // lists are already score-ordered; an unranked list keeps its build order,
    // which is the candidate the old unconditional first rule kept.
    // An exact whole word already covers the span; the fallback only fills a
    // gap the gate would otherwise leave empty.
    let covered = choices
        .iter()
        .any(|c| c.consumed == len && c.abbreviated == 0 && whole_word(c));
    let fallback = if covered {
        None
    } else {
        choices
            .iter()
            .find(|c| {
                c.consumed == len
                    && c.abbreviated == 0
                    && c.events.len() >= 2
                    && latin_free(c)
                    && script_pure(c)
                    && pairs_supported(&c.events)
                    && closes_with_word(&c.events)
                    && sentence_shaped(&c.events)
            })
            .filter(|c| {
                // The closing word is identified by its reading as well as its
                // text: 龙 | 确实 | 会 and 龙 | 缺 | 谁水 do not close the same
                // way even when they end on the same character.
                let closing = c
                    .events
                    .last()
                    .map(|event| (event.pinyin.as_str(), event.text.as_str()));
                !choices.iter().any(|other| {
                    other.consumed == len
                        && other.abbreviated == 0
                        && other.events.len() >= 2
                        && other
                            .events
                            .last()
                            .map(|event| (event.pinyin.as_str(), event.text.as_str()))
                            == closing
                        && attested(other)
                })
            })
            .map(|c| (c.candidate.text.clone(), c.candidate.comment.clone()))
    };
    choices.retain(|c| {
        if c.consumed != len {
            return true;
        }
        if fallback.as_ref().is_some_and(|(text, comment)| {
            *text == c.candidate.text && *comment == c.candidate.comment
        }) || whole_word(c)
            || pinned(c)
        {
            return true;
        }
        // A mixed abbreviation saves keystrokes; it is not evidence. It earns
        // its place on the same boundary and closing evidence as a full
        // composition, and it may not open on a lone character without
        // sentence evidence of its own: 龙 | 确实会 reads "queshui" for 确实会
        // the same way 学习 | 哦 reads "xo" for 习 | 哦, but only the second
        // one starts on a word. A whole-word abbreviation stays: it is a
        // single event and already returned above.
        if c.abbreviated != 0 {
            return latin_free(c)
                && script_pure(c)
                && pairs_supported(&c.events)
                && closes_with_word(&c.events)
                && (sentence_shaped(&c.events)
                    || c.events
                        .first()
                        .is_some_and(|first| first.text.chars().nth(1).is_some()));
        }
        attested(c)
    });
}

fn choice_bonus(choice: &Choice, snapshot: &RankingSnapshot, prefix: &str) -> i64 {
    let mut previous = prefix;
    let mut bonus = 0;
    for (index, event) in choice.events.iter().enumerate() {
        // Keep subject + verb + object competitive with a homophone that
        // consumes the verb as the last syllable of a different noun.
        if subject(previous)
            && choice
                .events
                .get(index + 1)
                .is_some_and(|object| is_object_pair(event, object))
        {
            bonus += SPOKEN_BOUNDARY_COST;
        }
        if index >= 2
            && final_particle(&event.text)
            && is_object_pair(&choice.events[index - 2], &choice.events[index - 1])
        {
            bonus += SPOKEN_BOUNDARY_COST;
        }
        if index >= 2 && event.text == "吧" {
            bonus += super::ranking::invitation_bonus(&choice.events[index - 2].text, previous);
        }
        bonus += super::ranking::dialogue_bonus(&event.pinyin, &event.text)
            + snapshot.word_bonus(&event.pinyin, &event.text)
            + snapshot.link_bonus(previous, &event.pinyin, &event.text);
        previous = &event.text;
    }
    bonus
}

#[derive(Clone, Copy)]
struct ScoredEdge<'a> {
    edge: &'a Choice,
    best: i64,
    bonuses: [i64; BEAM],
}

// Each destination is pruned independently. Keep only its best distinct
// identities in stable order, carrying the exact per-path bonuses into the
// expansion. A long list of mixed spellings need not be sorted or copied.
fn best_edges<'a>(
    edges: &'a [Choice],
    paths: &[Path],
    ranking: Option<&EdgeRanking<'_>>,
) -> impl Iterator<Item = ScoredEdge<'a>> {
    debug_assert!(paths.len() <= BEAM);
    let longest = edges.iter().map(|edge| edge.consumed).max().unwrap_or(0);
    let mut groups = vec![[None::<ScoredEdge>; EDGE_ALTERNATIVES]; longest + 1];
    for edge in edges {
        let group = &mut groups[edge.consumed];
        let mut bonuses = [0; BEAM];
        let best = if let Some(ranking) = ranking {
            let snapshot = ranking.snapshot;
            let prefix = ranking.prefix;
            let contexts = paths.iter().map(|path| {
                if path.text.is_empty() {
                    prefix
                } else {
                    path.text.as_str()
                }
            });
            // Single-word evidence is independent of the incoming path.
            if let [word] = edge.events.as_slice() {
                let base = super::ranking::dialogue_bonus(&word.pinyin, &word.text)
                    + snapshot.word_bonus(&word.pinyin, &word.text);
                for (bonus, context) in bonuses.iter_mut().zip(contexts) {
                    *bonus = base + ranking.link_bonus(context, &word.pinyin, &word.text);
                }
            } else {
                for (bonus, context) in bonuses.iter_mut().zip(contexts) {
                    *bonus = choice_bonus(edge, snapshot, context);
                }
            }
            edge.score + bonuses[..paths.len()].iter().copied().max().unwrap_or(0)
        } else {
            // The unranked lane retains the original build order.
            0
        };
        if group[EDGE_ALTERNATIVES - 1].is_some_and(|last| last.best >= best) {
            continue;
        }
        let insert = group.partition_point(|slot| slot.is_some_and(|old| old.best >= best));
        let remove = group
            .iter()
            .position(|slot| {
                slot.as_ref()
                    .is_some_and(|old| old.edge.candidate == edge.candidate)
            })
            .unwrap_or(EDGE_ALTERNATIVES - 1);
        // A stronger (or earlier, tied) occurrence already owns this identity.
        if remove < insert {
            continue;
        }
        group[insert..=remove].rotate_right(1);
        group[insert] = Some(ScoredEdge {
            edge,
            best,
            bonuses,
        });
    }
    groups.into_iter().flatten().flatten()
}

fn supplemental_cmp(a: &Path, b: &Path) -> std::cmp::Ordering {
    b.supplemental_score
        .cmp(&a.supplemental_score)
        .then_with(|| a.words.cmp(&b.words))
        .then_with(|| a.abbreviated.cmp(&b.abbreviated))
        .then_with(|| a.text.cmp(&b.text))
        .then_with(|| a.reading.cmp(&b.reading))
}

fn supplemental_step(graph: &mut [Vec<Path>], start: usize, edges: &[Choice]) {
    let mut edges: Vec<_> = edges.iter().collect();
    edges.sort_by(|a, b| {
        b.supplemental_score
            .cmp(&a.supplemental_score)
            .then_with(|| a.abbreviated.cmp(&b.abbreviated))
            .then_with(|| a.candidate.text.cmp(&b.candidate.text))
            .then_with(|| a.candidate.comment.cmp(&b.candidate.comment))
    });
    let mut per_end = std::collections::HashMap::new();
    let mut seen = HashSet::new();
    let paths = graph[start].clone();
    for edge in edges {
        let count = per_end.entry(edge.consumed).or_insert(0usize);
        if *count >= EDGE_ALTERNATIVES
            || !seen.insert((edge.consumed, &edge.candidate.text, &edge.candidate.comment))
        {
            continue;
        }
        *count += 1;
        let end = start + edge.consumed;
        let edge_events: Arc<[LearningEvent]> = edge.events.clone().into();
        for path in &paths {
            let mut events = path.events.clone();
            events.push(edge_events.clone());
            graph[end].push(Path {
                text: format!("{}{}", path.text, edge.candidate.text),
                reading: if path.reading.is_empty() {
                    edge.candidate.comment.clone()
                } else {
                    format!("{}'{}", path.reading, edge.candidate.comment)
                },
                events,
                score: path.score + edge.score,
                supplemental_score: path.supplemental_score + edge.supplemental_score,
                words: path.words + 1,
                abbreviated: path.abbreviated + edge.abbreviated,
            });
        }
        graph[end].sort_by(supplemental_cmp);
        let mut seen = HashSet::new();
        graph[end].retain(|p| seen.insert(p.text.clone()));
        graph[end].truncate(BEAM);
    }
}

fn decode_with_budget(
    lexicon: &Lexicon,
    raw: &str,
    expanded: &mut usize,
    limit: usize,
) -> Vec<Choice> {
    decode_lanes(lexicon, raw, expanded, limit, true)
}

fn decode_lanes(
    lexicon: &Lexicon,
    raw: &str,
    expanded: &mut usize,
    limit: usize,
    supplement: bool,
) -> Vec<Choice> {
    decode_ranked_lanes(lexicon, raw, expanded, limit, supplement, None, None)
}

fn decode_ranked_lanes(
    lexicon: &Lexicon,
    raw: &str,
    expanded: &mut usize,
    limit: usize,
    supplement: bool,
    ranking: Option<(&RankingSnapshot, &str)>,
    mut cache: Option<&mut DecodeCache>,
) -> Vec<Choice> {
    if raw.is_empty()
        || raw.len() > 128
        || !raw.bytes().all(|b| b.is_ascii_lowercase() || b == b'\'')
        || raw.starts_with('\'')
        || raw.contains("''")
    {
        return Vec::new();
    }
    let spoken = lexicon.uses_spoken_ranking();
    let mut output = lexicon.exact_choices(raw);
    if ranking.is_some() {
        for choice in &mut output {
            choice.apply_ranked_base_score(spoken);
        }
    }
    if raw.len() == 1 {
        if !b"aeiouv".contains(&raw.as_bytes()[0]) {
            let mut seen = HashSet::new();
            let mut choices: Vec<_> = lexicon
                .single_initial_choices(raw)
                .into_iter()
                .filter(|choice| seen.insert(choice.candidate.text.clone()))
                .collect();
            if ranking.is_some() {
                for choice in &mut choices {
                    choice.apply_ranked_base_score(spoken);
                }
            }
            rank_choices(&mut choices, ranking);
            return choices;
        }
        let mut seen: HashSet<_> = output
            .iter()
            .map(|choice| choice.candidate.text.clone())
            .collect();
        let mut initials = lexicon.single_initial_choices(raw);
        if ranking.is_some() {
            for choice in &mut initials {
                choice.apply_ranked_base_score(spoken);
            }
        }
        output.extend(
            initials
                .into_iter()
                .filter(|choice| seen.insert(choice.candidate.text.clone())),
        );
        rank_choices(&mut output, ranking);
        return output;
    }
    // Unranked clients also need a complete direct match. Leave exact words
    // and their learning identities in front of composed alternatives.
    if spoken && ranking.is_none() {
        let mut pairs = Vec::new();
        add_object_edges(lexicon, raw, 0, &mut pairs);
        for pair in pairs {
            if pair.consumed == raw.len()
                && !output
                    .iter()
                    .any(|c| c.candidate.text == pair.candidate.text)
            {
                output.push(pair);
            }
        }
    }
    let mut whole_mixed = Vec::new();
    let mut graph: Vec<Vec<Path>> = vec![Vec::new(); raw.len() + 1];
    graph[0].push(Path {
        text: String::new(),
        reading: String::new(),
        events: Vec::new(),
        score: 0,
        supplemental_score: 0,
        words: 0,
        abbreviated: 0,
    });
    let mut supplemental = vec![Vec::new(); raw.len() + 1];
    if supplement {
        supplemental[0] = graph[0].clone();
    }
    let mut resume = 0;
    if let Some(previous) = cache.as_mut().and_then(|cache| cache.0.take()) {
        if previous.raw.len() + 1 == raw.len()
            && raw.starts_with(&previous.raw)
            && ranking.map(|(_, prefix)| prefix) == previous.prefix.as_deref()
            && !(0..previous.start).any(|start| {
                let tail = &raw[start..];
                let mut new_pair = false;
                if spoken && ranking.is_some() {
                    object_edges(tail, |_, _, len| new_pair |= len == tail.len());
                }
                new_pair || lexicon.may_end_edge(tail)
            })
        {
            resume = previous.start;
            *expanded = previous.expanded;
            graph[resume..raw.len()].clone_from_slice(&previous.paths);
            if supplement {
                supplemental[resume..raw.len()].clone_from_slice(&previous.supplemental);
            }
        }
    }
    let edge_ranking = ranking.map(|(snapshot, prefix)| EdgeRanking::new(snapshot, prefix));
    for start in resume..raw.len() {
        if graph[start].is_empty() && supplemental[start].is_empty() {
            continue;
        }
        let before = *expanded;
        let mut extendible = false;
        let mixed = lexicon.mixed_prefix_search(&raw[start..], expanded, limit, &mut extendible);
        if extendible || start + 1 == raw.len() {
            if let Some(cache) = cache.take() {
                if start != 0 {
                    cache.0 = Some(Arc::new(Frontier {
                        raw: raw.to_owned(),
                        prefix: ranking.map(|(_, prefix)| prefix.to_owned()),
                        start,
                        expanded: before,
                        paths: graph[start..].to_vec(),
                        supplemental: if supplement {
                            supplemental[start..].to_vec()
                        } else {
                            Vec::new()
                        },
                    }));
                }
            }
        }
        if start == 0 {
            whole_mixed = mixed
                .iter()
                .filter(|c| c.consumed == raw.len())
                .cloned()
                .collect();
        }
        let mut edges = lexicon.graph_choices(
            &raw[start..],
            if ranking.is_some() {
                32
            } else {
                EDGE_ALTERNATIVES
            },
        );
        edges.extend(mixed);
        if !supplemental[start].is_empty() {
            supplemental_step(&mut supplemental, start, &edges);
        }
        // Exact/initial candidates keep their existing rank within equal abbreviation
        // counts. Sort before the per-end cap so less abbreviated mixed edges survive.
        edges.sort_by_key(|edge| edge.abbreviated);
        if ranking.is_some() {
            for edge in &mut edges {
                edge.apply_ranked_base_score(spoken);
            }
            if spoken {
                add_object_edges(lexicon, &raw[start..], start, &mut edges);
            }
        }
        let paths = std::mem::take(&mut graph[start]);
        for scored in best_edges(&edges, &paths, edge_ranking.as_ref()) {
            let edge = scored.edge;
            let end = start + edge.consumed;
            let edge_events: Arc<[LearningEvent]> = Arc::from(edge.events.as_slice());
            for (path, bonus) in paths.iter().zip(scored.bonuses) {
                let boundary_cost = if spoken && ranking.is_some() && path.words != 0 {
                    SPOKEN_BOUNDARY_COST
                } else {
                    0
                };
                let score = path.score + edge.score + bonus - boundary_cost;
                if ranking.is_some()
                    && graph[end].len() == BEAM
                    && graph[end][BEAM - 1].score > score
                {
                    continue;
                }
                let mut events = path.events.clone();
                events.push(edge_events.clone());
                graph[end].push(Path {
                    text: format!("{}{}", path.text, edge.candidate.text),
                    reading: if path.reading.is_empty() {
                        edge.candidate.comment.clone()
                    } else {
                        format!("{}'{}", path.reading, edge.candidate.comment)
                    },
                    events,
                    score,
                    supplemental_score: path.supplemental_score
                        + if ranking.is_some() {
                            edge.score - boundary_cost
                        } else {
                            edge.supplemental_score
                        },
                    words: path.words + edge.events.len().max(1),
                    abbreviated: path.abbreviated + edge.abbreviated,
                });
            }
            if ranking.is_some() {
                graph[end].sort_by(|a, b| {
                    b.score
                        .cmp(&a.score)
                        .then_with(|| a.text.cmp(&b.text))
                        .then_with(|| a.reading.cmp(&b.reading))
                });
                // At most two beams. Keep the first occurrence in score order
                // without allocating a set and copying every sentence.
                let paths = &mut graph[end];
                let mut count = 0;
                for i in 0..paths.len() {
                    if !paths[..count].iter().any(|p| p.text == paths[i].text) {
                        paths.swap(count, i);
                        count += 1;
                        if count == BEAM {
                            break;
                        }
                    }
                }
                paths.truncate(count);
            } else {
                trim(&mut graph[end]);
            }
        }
    }
    let mut seen: HashSet<_> = output
        .iter()
        .map(|c| (c.candidate.text.clone(), c.consumed))
        .collect();
    output.extend(
        lexicon
            .initial_choices(raw)
            .into_iter()
            .map(|mut choice| {
                if ranking.is_some() {
                    choice.abbreviated = choice
                        .candidate
                        .comment
                        .split('\'')
                        .filter(|s| s.len() > 1)
                        .count();
                    choice.penalize_abbreviations();
                    choice.apply_ranked_base_score(spoken);
                }
                choice
            })
            .filter(|c| seen.insert((c.candidate.text.clone(), c.consumed))),
    );
    output.extend(
        whole_mixed
            .into_iter()
            .map(|mut choice| {
                if ranking.is_some() {
                    choice.apply_ranked_base_score(spoken);
                }
                choice
            })
            .filter(|c| seen.insert((c.candidate.text.clone(), c.consumed))),
    );
    let legacy = &graph[raw.len()];
    let mut composed: Vec<_> = legacy.iter().filter(|p| p.abbreviated == 0).collect();
    if spoken && ranking.is_none() {
        // Without a snapshot, equal-length readings otherwise break ties by
        // Unicode order (区 before 去). Prefer an attested time + motion
        // boundary only among equally segmented full spellings. Leave whole
        // dictionary rows and abbreviated paths in their original lanes.
        composed.sort_by_key(|path| {
            let motion = matches!(path.events.as_slice(), [first, second, ..]
                if second.first().is_some_and(|word| word.text.starts_with('去'))
                    && first.last().is_some_and(|word| super::ranking::subject_time(&word.text)));
            (path.words, !motion)
        });
    }
    let mut mixed: Vec<_> = legacy
        .iter()
        .filter(|p| p.abbreviated > 0)
        // A duplicate supplemental spelling must not replace legacy word-event
        // segmentation or its original score, even if the new path scores higher.
        .chain(
            supplemental[raw.len()]
                .iter()
                .filter(|p| p.abbreviated > 0 && !legacy.iter().any(|old| old.text == p.text)),
        )
        .collect();
    mixed.sort_by(|a, b| supplemental_cmp(a, b));
    composed.extend(mixed);
    for path in composed.into_iter().filter(|path| path.words > 1) {
        let unique = seen.insert((path.text.clone(), raw.len()));
        if unique || ranking.is_some() {
            let composed = Choice {
                candidate: Candidate::new(&path.text, &path.reading),
                consumed: raw.len(),
                events: path
                    .events
                    .iter()
                    .flat_map(|events| events.iter().cloned())
                    .collect(),
                // Context has already influenced pruning; final candidates
                // receive the same contribution exactly once below.
                score: if ranking.is_some() {
                    path.supplemental_score
                } else {
                    path.score
                },
                supplemental_score: path.supplemental_score,
                abbreviated: path.abbreviated,
                // A composition has no dictionary phrase count of its own.
                weight: 0,
                emoji: false,
            };
            if unique {
                output.push(composed);
            } else if let Some((snapshot, prefix)) = ranking {
                // A low-confidence whole-word entry should not suppress a
                // better-scoring decomposition of the same reading and text.
                // Retain its original learning identity and use the stronger
                // score once, without stacking the two paths' bonuses.
                if let Some(existing) = output.iter_mut().find(|choice| {
                    choice.candidate == composed.candidate
                        && choice.consumed == composed.consumed
                        && choice.abbreviated == composed.abbreviated
                }) {
                    let composed_score = composed.score + choice_bonus(&composed, snapshot, prefix);
                    existing.score = existing
                        .score
                        .max(composed_score - choice_bonus(existing, snapshot, prefix));
                }
            }
        }
    }
    let mut partial: Vec<_> = lexicon
        .prefix_choices(raw)
        .into_iter()
        .map(|mut choice| {
            if ranking.is_some() {
                choice.apply_ranked_base_score(spoken);
            }
            choice
        })
        .filter(|c| c.consumed < raw.len())
        .collect();
    partial.sort_by(|a, b| {
        b.consumed
            .cmp(&a.consumed)
            .then_with(|| b.score.cmp(&a.score))
            .then_with(|| a.candidate.text.cmp(&b.candidate.text))
    });
    output.extend(
        partial
            .into_iter()
            .filter(|c| seen.insert((c.candidate.text.clone(), c.consumed))),
    );
    if spoken && raw.len() >= 4 {
        if let Some((snapshot, _)) = ranking {
            balance_abbreviated_phrases(&mut output, raw.len(), snapshot);
        }
    }
    rank_choices(&mut output, ranking);
    // One syllable merges its single characters with the split words that share
    // its keystrokes in every host context. Explicit separators, pinned
    // preferences and a repeatedly chosen split word still win. Applied after
    // ranking so learning bonuses are already part of both scores.
    if spoken && raw.len() <= 6 && !raw.contains('\'') {
        favor_unsplit_syllable(raw, &mut output, ranking);
    }
    if spoken {
        filter_compositions(&mut output, raw.len(), ranking);
    }
    output
}

// Distinguish dian from di'an in every host context. The single characters
// whose reading is the whole input and the split words that read their
// separators into it are equally complete readings of the same keystrokes, so
// they can share one usage-frequency sequence. The single characters keep their
// own order; a split word with phrase evidence at or above
// `SPLIT_WORD_PROMOTION_FLOOR` is placed where its weight fits between the
// single characters' bucketed base weights read at `SPLIT_WORD_WEIGHT_SCALE`,
// never ahead of the syllable's most frequent characters, and every split word
// below that floor stays behind all of them. The sequence moves as one group
// ahead of every other complete candidate, in that order. A split word that was
// itself selected repeatedly keeps its earned priority; explicit preferences
// are applied later by the session.
fn favor_unsplit_syllable(
    raw: &str,
    choices: &mut Vec<Choice>,
    ranking: Option<(&RankingSnapshot, &str)>,
) {
    let learned_split = |c: &Choice| {
        c.candidate.comment.contains('\'')
            && ranking.is_some_and(|(snapshot, _)| {
                snapshot.learned_count(&c.candidate.comment, &c.candidate.text)
                    >= UNSPLIT_LEARNING_OVERRIDE_COUNT
            })
    };
    // Host-adjacency priors describe the phrase around a syllable, so
    // homophones of one standalone syllable compare on their own evidence.
    let own = |c: &Choice| match ranking {
        Some((snapshot, prefix)) => {
            c.score - snapshot.link_bonus(prefix, &c.candidate.comment, &c.candidate.text)
        }
        None => c.score,
    };
    // Complete candidates of the bucket: the single characters whose reading is
    // the whole input, and the split words that read their separators into it.
    let mut singles: Vec<usize> = Vec::new();
    let mut splits: Vec<(usize, u32)> = Vec::new();
    let mut other_max: Option<i64> = None;
    let mut earned_max: Option<i64> = None;
    for (index, c) in choices.iter().enumerate() {
        if c.consumed != raw.len() || c.abbreviated != 0 {
            continue;
        }
        if c.candidate.comment == raw && c.candidate.text.chars().count() == 1 {
            singles.push(index);
        } else if learned_split(c) {
            earned_max = Some(earned_max.map_or(c.score, |score: i64| score.max(c.score)));
        } else if c.candidate.comment.contains('\'') && c.candidate.comment.replace('\'', "") == raw
        {
            // A split word reads exactly the typed syllable, only written with
            // the boundary it needs: `dian` and `di'an` are the same keystrokes,
            // while `di'er` for `de` is a different reading altogether.
            splits.push((index, c.weight));
        } else {
            other_max = Some(other_max.map_or(c.score, |score: i64| score.max(c.score)));
        }
    }
    // Only a single typed syllable has both kinds: without its single
    // characters the input is a longer reading (`nihao`), and without split
    // words there is nothing to merge, so every other input keeps its order.
    if singles.is_empty() || splits.is_empty() {
        return;
    }
    // Homophones of one standalone syllable keep their own frequency order.
    singles.sort_by(|a, b| {
        own(&choices[*b])
            .cmp(&own(&choices[*a]))
            .then_with(|| choices[*a].candidate.text.cmp(&choices[*b].candidate.text))
            .then_with(|| {
                choices[*a]
                    .candidate
                    .comment
                    .cmp(&choices[*b].candidate.comment)
            })
    });
    splits.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| {
                choices[a.0]
                    .candidate
                    .text
                    .cmp(&choices[b.0].candidate.text)
            })
            .then_with(|| {
                choices[a.0]
                    .candidate
                    .comment
                    .cmp(&choices[b.0].candidate.comment)
            })
    });
    // Only split words above the promotion floor compete with the characters;
    // the rest stay behind every one of them, as they did before the merge.
    let splits_len = splits.len();
    let (promoted, trailing): (Vec<_>, Vec<_>) = splits
        .into_iter()
        .partition(|(_, weight)| *weight >= SPLIT_WORD_PROMOTION_FLOOR);
    // A promoted split word joins the sequence just before the first single it
    // outranks on the shared scale, so a frequent word such as 西安 lands
    // between the frequent characters and the rare ones instead of behind all
    // of them. It never takes the lead from the syllable's most frequent
    // characters: none of them is ever passed, whatever its own score order.
    // A split word that was chosen repeatedly is placed by `earned_max` instead.
    let top_weight = singles
        .iter()
        .map(|index| choices[*index].weight)
        .max()
        .unwrap_or(0);
    let top_end = singles
        .iter()
        .rposition(|index| choices[*index].weight == top_weight)
        .unwrap_or(0);
    let mut merged: Vec<usize> = Vec::with_capacity(singles.len() + splits_len);
    let mut pending = promoted.into_iter();
    let mut next_split = pending.next();
    for (rank, index) in singles.iter().enumerate() {
        if rank > top_end {
            let scaled = choices[*index]
                .weight
                .saturating_mul(SPLIT_WORD_WEIGHT_SCALE);
            while let Some((split, weight)) = next_split {
                if weight <= scaled {
                    break;
                }
                merged.push(split);
                next_split = pending.next();
            }
        }
        merged.push(*index);
    }
    if let Some((split, _)) = next_split {
        merged.push(split);
    }
    merged.extend(pending.map(|(split, _)| split));
    merged.extend(trailing.into_iter().map(|(split, _)| split));
    // The group's leader sits just above every other complete candidate; an
    // earned split word keeps its place above the group when its own score
    // already demands it. A syllable can carry more than 64 homophones, so the
    // leader rises further when the whole group must still fit above the rest
    // in strict order.
    let baseline = other_max.unwrap_or_else(|| {
        merged
            .iter()
            .map(|index| own(&choices[*index]))
            .max()
            .unwrap_or(0)
    });
    let mut target = baseline + 64;
    if let Some(earned) = earned_max {
        target = target.max(earned - 64);
    }
    target = target.max(baseline + merged.len() as i64);
    // The merged order *is* the result, so each member takes its rank's score
    // instead of its own: a strong phrase bonus or a learned split word must not
    // step back out of the frequency sequence once it is inside it.
    for (rank, index) in merged.iter().enumerate() {
        choices[*index].score = target - rank as i64;
    }
    if ranking.is_some() {
        // Restore the ranking order used by `rank_choices`.
        choices.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.candidate.text.cmp(&b.candidate.text))
                .then_with(|| a.candidate.comment.cmp(&b.candidate.comment))
        });
        return;
    }
    // Legacy decoding never sorts afterwards, so place the group ahead of
    // every other complete candidate in its original order.
    let mut placed = Vec::with_capacity(choices.len());
    let mut rest = Vec::with_capacity(choices.len());
    // Members are emitted in merged order, everyone else in original order.
    let mut ordered: Vec<Option<Choice>> = choices.drain(..).map(Some).collect();
    for index in &merged {
        if let Some(choice) = ordered[*index].take() {
            placed.push(choice);
        }
    }
    for choice in ordered.into_iter().flatten() {
        rest.push(choice);
    }
    placed.extend(rest);
    *choices = placed;
}

// In wzadh, interpreting z+a as a full za saves two initial costs.
// Neutralize that saving for at most one merged pair of initials and
// only on speculative two-word alternatives. Keep sentences, exact readings,
// learned links and the relative order of competing dictionary words intact.
fn balance_abbreviated_phrases(choices: &mut [Choice], len: usize, snapshot: &RankingSnapshot) {
    use super::CandidatePreference::{Hide, Lower};
    // 128 is the normal weight of a manually supplied practical entry.
    // This leaves the much larger tail of weight-one automatic readings
    // unable to displace a composition.
    let Some(initials) = choices
        .iter()
        .filter(|c| {
            c.consumed == len
                && c.abbreviated >= 3
                && c.weight >= 128
                && c.events.len() == 1
                && c.candidate.text.chars().nth(3).is_some()
                && !matches!(snapshot.preference(&c.candidate), Some(Hide | Lower))
        })
        .map(|c| c.abbreviated)
        .max()
    else {
        return;
    };
    for c in choices {
        if c.consumed != len || c.abbreviated < 2 || c.abbreviated >= initials || c.weight != 0 {
            continue;
        }
        if let [left, right] = c.events.as_slice() {
            if !sentence_shaped(&c.events)
                && snapshot.phrase_bonus(&left.text, &right.pinyin, &right.text) == 0
            {
                let saved = (initials - c.abbreviated).min(2) as i64;
                c.score -=
                    saved * (INITIAL_COST + RANKED_ABBREVIATION_COST + SPOKEN_ABBREVIATION_COST);
            }
        }
    }
}

fn rank_choices(choices: &mut [Choice], ranking: Option<(&RankingSnapshot, &str)>) {
    if let Some((snapshot, prefix)) = ranking {
        for choice in choices.iter_mut() {
            choice.score += choice_bonus(choice, snapshot, prefix);
        }
        choices.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.candidate.text.cmp(&b.candidate.text))
                .then_with(|| a.candidate.comment.cmp(&b.candidate.comment))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abbreviation_balance_preserves_personal_links_and_noncompeting_readings() {
        let lexicon = Lexicon::builtin().unwrap();
        let mut snapshot = RankingSnapshot::default();
        let raw = "wzadh";
        let choices = decode_ranked(&lexicon, raw, &snapshot, "");
        let find = |word| {
            choices
                .iter()
                .find(|c| c.candidate.text == word)
                .unwrap()
                .clone()
        };
        let mut word = find("无障碍导航");
        let pair = find("玩砸电话");
        let score = |word: &Choice, pair: &Choice, snapshot: &RankingSnapshot| {
            let mut choices = [word.clone(), pair.clone()];
            balance_abbreviated_phrases(&mut choices, raw.len(), snapshot);
            assert_eq!(choices[0], *word);
            choices[1].score
        };
        assert!(score(&word, &pair, &snapshot) < pair.score);
        let mut exact = pair.clone();
        exact.abbreviated = 0;
        assert_eq!(score(&word, &exact, &snapshot), exact.score);
        word.weight = 1;
        assert_eq!(score(&word, &pair, &snapshot), pair.score);
        word.weight = 128;
        snapshot
            .links
            .insert(("玩砸".into(), "dian'hua".into(), "电话".into()), (3, 1));
        assert_eq!(score(&word, &pair, &snapshot), pair.score);
    }

    #[test]
    fn single_syllable_merges_split_words_by_calibrated_frequency() {
        let lexicon = Lexicon::builtin().unwrap();
        let snapshot = RankingSnapshot::default();
        let complete = |raw: &str| -> Vec<String> {
            decode_ranked(&lexicon, raw, &snapshot, "")
                .into_iter()
                .filter(|c| c.consumed == raw.len() && c.abbreviated == 0)
                .map(|c| c.candidate.text)
                .collect()
        };
        // 西安 2576 competes with characters read at eight times their bucketed
        // weight: 线 323 × 8 = 2584 stays above it, 显 316 × 8 = 2528 below it.
        let xian = complete("xian");
        assert_eq!(xian.first().map(String::as_str), Some("先"), "{xian:?}");
        let xi = xian.iter().position(|text| text == "西安").expect("西安");
        assert!((3..=4).contains(&xi), "{xian:?}");
        let rare = xian.iter().position(|text| text == "显").expect("显");
        assert!(xi < rare, "{xian:?}");
        // A split word with phrase evidence is placed right after the characters
        // it outranks, but it never passes the syllable's highest-weighted
        // character: 提案 2882 and 图案 5932 exceed the scaled 天 340 (2720) and
        // 团 321 (2568) and still stay behind them.
        for (raw, first, split) in [
            ("tian", "天", "提案"),
            ("tuan", "团", "图案"),
            ("nia", "㖸", "你啊"),
            ("yue", "月", "余额"),
            ("xian", "先", "西安"),
        ] {
            let list = complete(raw);
            assert_eq!(
                list.first().map(String::as_str),
                Some(first),
                "{raw}: {list:?}"
            );
            let position = list
                .iter()
                .position(|text| text == split)
                .unwrap_or_else(|| panic!("{raw}: {split} in {list:?}"));
            assert!(
                (1..=5).contains(&position),
                "{raw}: {split} at {position} of {:?}",
                &list[..7]
            );
        }
        // Below the promotion floor a split word stays behind every character of
        // its syllable: 苏安 641, 除按 337, 骑岸 257 and 堤岸 136.
        for (raw, split) in [
            ("suan", "苏安"),
            ("chuan", "除按"),
            ("qian", "骑岸"),
            ("dian", "堤岸"),
        ] {
            let choices = decode_ranked(&lexicon, raw, &snapshot, "");
            let list: Vec<_> = choices
                .iter()
                .filter(|c| c.consumed == raw.len() && c.abbreviated == 0)
                .collect();
            let position = list
                .iter()
                .position(|c| c.candidate.text == split)
                .unwrap_or_else(|| panic!("{raw}: {split} missing"));
            let last_single = list
                .iter()
                .rposition(|c| c.candidate.comment == raw && c.candidate.text.chars().count() == 1)
                .expect("singles");
            assert!(
                last_single < position,
                "{raw}: {split} at {position}, singles end at {last_single}"
            );
        }
        // Invariant: no split word outranks the syllable's highest-weighted
        // character. Only a repeatedly chosen split word may, and
        // `only_a_repeatedly_chosen_split_word_outranks_the_syllable` guards it.
        for raw in [
            "xian", "tian", "tuan", "nia", "yue", "suan", "dian", "qian", "chuan", "jian", "jiang",
            "liang",
        ] {
            let choices = decode_ranked(&lexicon, raw, &snapshot, "");
            let list: Vec<_> = choices
                .iter()
                .filter(|c| c.consumed == raw.len() && c.abbreviated == 0)
                .collect();
            let single =
                |c: &&Choice| c.candidate.comment == raw && c.candidate.text.chars().count() == 1;
            let top = list
                .iter()
                .filter(|c| single(c))
                .map(|c| c.weight)
                .max()
                .unwrap_or_else(|| panic!("{raw}: no single character"));
            let top_end = list
                .iter()
                .rposition(|c| single(c) && c.weight == top)
                .expect("top character");
            assert!(
                single(&list[0]),
                "{raw}: {} leads instead of a character",
                list[0].candidate.text
            );
            if let Some(split) = list.iter().position(|c| {
                c.candidate.comment.contains('\'') && c.candidate.comment.replace('\'', "") == raw
            }) {
                assert!(
                    top_end < split,
                    "{raw}: {:?} leads before a weight-{top} character",
                    list[..=split]
                        .iter()
                        .map(|c| c.candidate.text.as_str())
                        .collect::<Vec<_>>()
                );
            }
        }
        // Homophones of one syllable keep their own frequency order, so the
        // merged sequence never reshuffles characters among themselves.
        for (raw, first) in [
            ("dian", "点"),
            ("qian", "前"),
            ("chuan", "传"),
            ("jian", "见"),
            ("jiang", "将"),
            ("liang", "两"),
        ] {
            assert_eq!(
                complete(raw).first().map(String::as_str),
                Some(first),
                "{raw}"
            );
        }
        // An explicit separator keeps the split word first.
        assert_eq!(complete("di'an").first().map(String::as_str), Some("堤岸"));
    }

    #[test]
    fn personal_links_never_release_but_explicit_pins_do() {
        let lexicon = Lexicon::builtin().unwrap();
        let mut snapshot = RankingSnapshot::default();
        let raw = "jianwangqiu";
        let present = |s: &RankingSnapshot, text: &str| {
            decode_ranked(&lexicon, raw, s, "")
                .into_iter()
                .any(|c| c.candidate.text == text && c.consumed == raw.len() && c.events.len() == 2)
        };
        // The curated verb-object pair is the only whole-span composition; the
        // homophone verbs with the same reading must not come back with it.
        assert!(present(&snapshot, "捡网球"));
        for text in ["见网球", "间网球", "剑网球", "件网球", "建网球"] {
            assert!(!present(&snapshot, text), "{text}");
        }
        snapshot
            .links
            .insert(("见".into(), "wang'qiu".into(), "网球".into()), (32, 1));
        assert!(
            !present(&snapshot, "见网球"),
            "a personal link only adds score, it never attests a boundary"
        );
        snapshot.links.clear();
        snapshot
            .preferences
            .entry("见网球".into())
            .or_default()
            .insert(
                "jian'wang'qiu".into(),
                crate::engine::CandidatePreference::Pin,
            );
        assert!(present(&snapshot, "见网球"));
    }

    #[test]
    fn curated_pairs_survive_and_homophone_subjects_stay_separate() {
        let lexicon = Lexicon::builtin().unwrap();
        let snapshot = RankingSnapshot::default();
        for (raw, expected) in [
            ("qugongsi", "去公司"),
            ("jiantongshi", "见同事"),
            ("jianshujuku", "建数据库"),
            ("jianlanqiu", "捡篮球"),
            ("qujianwangqiu", "去捡网球"),
            ("daiyanjing", "戴眼镜"),
            ("jianbeike", "捡贝壳"),
        ] {
            assert!(
                decode_ranked(&lexicon, raw, &snapshot, "")
                    .into_iter()
                    .any(|c| { c.candidate.text == expected && c.consumed == raw.len() }),
                "{raw}: missing {expected}"
            );
        }
        let compositions = |snapshot: &RankingSnapshot, raw: &str| {
            decode_ranked(&lexicon, raw, snapshot, "")
                .into_iter()
                .filter(|c| c.consumed == raw.len() && c.events.len() >= 2)
                .map(|c| c.candidate.text)
                .collect::<Vec<_>>()
        };
        // Homophone subjects of the same verb-object reading are different
        // sentences: 他捡网球 and 她捡网球 are both offered, while the refused
        // homophone verbs never come back.
        let texts = compositions(&snapshot, "tajianwangqiu");
        assert!(texts.contains(&"他捡网球".to_owned()), "{texts:?}");
        assert!(texts.contains(&"她捡网球".to_owned()), "{texts:?}");
        for bad in ["见网球", "间网球", "剑网球", "件网球", "建网球"] {
            assert!(
                !texts.iter().any(|text| text.ends_with(bad)),
                "{texts:?}: {bad}"
            );
        }
        // An exact whole word covers the span, so no fallback composition joins.
        assert!(compositions(&snapshot, "jianbeike").is_empty());
        // An explicit pin survives alongside the competing composition.
        let mut pinned = RankingSnapshot::default();
        pinned
            .preferences
            .entry("她捡网球".into())
            .or_default()
            .insert(
                "ta'jian'wang'qiu".into(),
                crate::engine::CandidatePreference::Pin,
            );
        let texts = compositions(&pinned, "tajianwangqiu");
        assert!(texts.len() >= 2, "{texts:?}");
        assert!(texts.contains(&"她捡网球".to_owned()), "{texts:?}");
    }

    #[test]
    fn learned_frequency_cannot_release_a_refused_composition() {
        let lexicon = Lexicon::builtin().unwrap();
        let mut snapshot = RankingSnapshot::default();
        snapshot
            .words
            .insert(("jian".into(), "见".into()), (2000, 10));
        snapshot
            .words
            .insert(("wang'qiu".into(), "网球".into()), (2000, 10));
        let choices = decode_ranked(&lexicon, "jianwangqiu", &snapshot, "");
        assert_eq!(choices[0].candidate.text, "捡网球");
        assert!(!choices.iter().any(|c| c.candidate.text == "见网球"));
    }

    #[test]
    fn locations_use_neighboring_words_without_losing_the_other_reading() {
        let lexicon = Lexicon::builtin().unwrap();
        let snapshot = RankingSnapshot::default();
        for (raw, expected) in [
            ("womenxuanzainalijianmian", "我们选在哪里见面"),
            ("huodongxuanzaibeijing", "活动选在北京"),
            ("xuanzaixintou", "悬在心头"),
            ("womenxuanzaikongzhong", "我们悬在空中"),
            ("womenzainalijianmian", "我们在哪里见面"),
            ("womenzainalijianmianba", "我们在那里见面吧"),
            ("womenzainalijiheba", "我们在那里集合吧"),
            ("nizainalima", "你在那里吗"),
            ("qingwennizainalishangban", "请问你在哪里上班"),
        ] {
            let choices = decode_ranked(&lexicon, raw, &snapshot, "");
            let first = choices
                .iter()
                .find(|c| c.consumed == raw.len())
                .expect("complete candidate");
            assert_eq!(first.candidate.text, expected, "{raw}");
            assert_eq!(first.candidate.comment.replace('\'', ""), raw);
        }
        let choices = decode_ranked(&lexicon, "xuanzainali", &snapshot, "");
        for alternative in ["选在哪里", "选在那里", "悬在那里"] {
            assert!(
                choices.iter().any(|c| c.candidate.text == alternative),
                "{alternative}"
            );
        }
    }

    #[test]
    fn subject_times_and_requests_survive_compound_dictionary_edges() {
        let lexicon = Lexicon::builtin().unwrap();
        let snapshot = RankingSnapshot::default();
        for (raw, expected) in [
            ("womingtianqutushuguan", "我明天去图书馆"),
            ("womingtianquyiyuan", "我明天去医院"),
            ("womingtianyoukong", "我明天有空"),
            ("qingbangwodakaidiannao", "请帮我打开电脑"),
            ("qingbangwoqueren", "请帮我确认"),
            ("qingbangwojiancha", "请帮我检查"),
        ] {
            for choices in [
                decode(&lexicon, raw),
                decode_ranked(&lexicon, raw, &snapshot, ""),
            ] {
                let first = choices
                    .iter()
                    .find(|c| c.consumed == raw.len())
                    .expect("complete candidate");
                assert_eq!(first.candidate.text, expected, "{raw}");
                assert_eq!(first.abbreviated, 0);
            }
        }
        for rejected in ["我明白", "他见", "请柬", "请假条", "我昨天的", "穿靴"] {
            assert!(!sentence_opener(rejected), "{rejected}");
        }
    }

    #[test]
    fn typed_sentences_close_on_a_word_and_survive_the_gate() {
        let lexicon = Lexicon::builtin().unwrap();
        let snapshot = RankingSnapshot::default();
        for (raw, expected) in [
            ("yiwanchengchugao", "已完成初稿"),
            ("yiwanchengceshi", "已完成测试"),
            ("benzhouwancheng", "本周完成"),
            ("qingyuyiqueren", "请予以确认"),
            ("daolouxiageiwodadianhua", "到楼下给我打电话"),
        ] {
            let choices = decode_ranked(&lexicon, raw, &snapshot, "");
            let first = choices
                .iter()
                .find(|c| c.consumed == raw.len())
                .unwrap_or_else(|| panic!("{raw}: no complete candidate"));
            assert_eq!(first.candidate.text, expected, "{raw}");
        }
        // The reading that ends on one bare character is a decoding leftover,
        // so it never takes the first slot.
        let choices = decode_ranked(&lexicon, "yiwanchengchugao", &snapshot, "");
        let complete = choices
            .iter()
            .find(|c| c.consumed == "yiwanchengchugao".len())
            .expect("a complete candidate");
        assert_ne!(complete.candidate.text, "一万惩处高");
    }

    #[test]
    fn unsplit_syllable_leads_in_every_host_context() {
        let lexicon = Lexicon::builtin().unwrap();
        for (raw, first) in [
            ("dian", "点"),
            ("qian", "前"),
            ("chuan", "传"),
            ("jian", "见"),
            ("xian", "先"),
        ] {
            for prefix in ["", "我", "今天", "我在", "我先"] {
                let snapshot = RankingSnapshot::default();
                let choices = decode_ranked(&lexicon, raw, &snapshot, prefix);
                let complete: Vec<_> = choices.iter().filter(|c| c.consumed == raw.len()).collect();
                assert_eq!(complete[0].candidate.text, first, "{prefix}/{raw}");
                // A split word competes with the syllable's characters at
                // SPLIT_WORD_WEIGHT_SCALE: 西安 2576 (≈ 线 323 × 8) joins the
                // first page, while 堤岸 136, 骑岸 257 and 除按 337 stay behind
                // the common characters of their syllable.
                let listed = || {
                    complete
                        .iter()
                        .map(|c| (&c.candidate.text, &c.candidate.comment))
                        .collect::<Vec<_>>()
                };
                for (index, c) in complete.iter().enumerate() {
                    if !c.candidate.comment.contains('\'') || c.candidate.text == "西安" {
                        continue;
                    }
                    assert!(
                        index >= 7,
                        "{prefix}/{raw}: {} reached the first page: {:?}",
                        c.candidate.text,
                        listed()
                    );
                }
                if raw == "xian" {
                    let position = |text: &str| {
                        complete
                            .iter()
                            .position(|c| c.candidate.text == text)
                            .unwrap_or_else(|| panic!("{prefix}/{raw}: {text}: {:?}", listed()))
                    };
                    assert!(
                        position("线") < position("西安") && position("西安") < position("显"),
                        "{prefix}/{raw}: {:?}",
                        listed()
                    );
                }
            }
        }
        // An explicit separator keeps the split word first.
        let snapshot = RankingSnapshot::default();
        let choices = decode_ranked(&lexicon, "di'an", &snapshot, "");
        assert_eq!(
            choices
                .iter()
                .find(|c| c.consumed == "di'an".len())
                .unwrap()
                .candidate
                .text,
            "堤岸"
        );
    }

    #[test]
    fn only_a_repeatedly_chosen_split_word_outranks_the_syllable() {
        let lexicon = Lexicon::builtin().unwrap();
        let position = |count: u32| {
            let mut snapshot = RankingSnapshot::default();
            snapshot
                .words
                .insert(("di'an".into(), "堤岸".into()), (count, 1));
            let complete: Vec<_> = decode_ranked(&lexicon, "dian", &snapshot, "我")
                .into_iter()
                .filter(|c| c.consumed == 4)
                .map(|c| c.candidate.text)
                .collect();
            (
                complete.iter().position(|t| t == "堤岸").unwrap(),
                complete.iter().position(|t| t == "点").unwrap(),
                complete,
            )
        };
        let (bank, point, list) = position(2);
        assert!(point < bank, "{list:?}");
        let (bank, point, list) = position(3);
        assert!(bank < point, "{list:?}");
    }

    #[test]
    fn object_pairs_are_attested_and_require_full_syllables() {
        let lexicon = Lexicon::builtin().unwrap();
        let mut seen = HashSet::new();
        let mut missing = Vec::new();
        for &(verb, objects) in OBJECTS.iter().chain(COURTESY) {
            assert!(lexicon.contains_exact_pair(verb.0, verb.1));
            for &object in objects {
                assert!(seen.insert((verb, object)));
                if !lexicon.contains_exact_pair(object.0, object.1) {
                    missing.push(object);
                }
            }
        }
        assert!(missing.is_empty(), "{missing:?}");
        assert!(decode(&lexicon, "jianwangqiu")
            .iter()
            .any(|c| c.candidate.text == "捡网球" && c.events.len() == 2));
        for raw in ["dengdaiyanshou", "deng'daiyanshou", "dengdai'yan'shou"] {
            let mut matches = Vec::new();
            object_edges(raw, |v, o, len| matches.push((v.1, o.1, len)));
            assert_eq!(matches, [("等待", "验收", raw.len())]);
        }
        for raw in [
            "jianwq",
            "ji'anwangqiu",
            "jianwan'gqiu",
            "jwangqiu",
            "den'gdaiyanshou",
            "qingcha'sh'oufujian",
        ] {
            object_edges(raw, |_, _, _| panic!("invalid pair for {raw}"));
        }
    }

    #[test]
    fn unevidenced_two_event_guesses_never_reach_the_candidates() {
        let lexicon = Lexicon::builtin().unwrap();
        let snapshot = RankingSnapshot::default();
        for (raw, banned) in [
            ("tingwangqiu", "听妄求"),
            ("quwangqiu", "去往求"),
            ("kanwangqiu", "看望求"),
            ("chiwangqiu", "痴望求"),
            ("maiwangqiu", "麦网求"),
            ("daiwangqiu", "大王求"),
            ("chuanwangqiu", "除按妄求"),
            ("kankouhong", "看口红"),
            ("tingtushuguan", "听图书馆"),
            ("chilanqiuchang", "吃篮球场"),
            ("daikuaidi", "带快递"),
            ("chuanxuexiao", "穿靴西岙"),
        ] {
            let full: Vec<_> = decode_ranked(&lexicon, raw, &snapshot, "")
                .into_iter()
                .filter(|c| c.consumed == raw.len() && c.events.len() >= 2)
                .map(|c| c.candidate.text)
                .collect();
            assert!(
                !full.iter().any(|text| text == banned),
                "{raw}: kept {banned} in {full:?}"
            );
        }
        // A sentence-led two-event reading and long phrases still come through.
        for (raw, expected) in [
            ("woyaomaicai", "我要买菜"),
            ("niqunaer", "你去那儿"),
            ("qujianwangqiu", "去捡网球"),
            ("bangwojianwangqiu", "帮我捡网球"),
        ] {
            assert!(
                decode_ranked(&lexicon, raw, &snapshot, "")
                    .iter()
                    .any(|c| c.candidate.text == expected
                        && c.consumed == raw.len()
                        && c.events.len() >= 2),
                "{raw}: lost {expected}"
            );
        }
    }

    #[test]
    fn incremental_frontier_matches_fresh_beams_and_learning_events() {
        let lexicon = Lexicon::builtin().unwrap();
        let mut snapshot = RankingSnapshot::default();
        snapshot
            .words
            .insert(("hui'yi".into(), "回忆".into()), (15, 0));
        let mut cache = DecodeCache::default();
        let mut legacy = DecodeCache::default();
        let mut saved = false;
        for phrase in [
            "womenmingtianzailiaozhegewenti",
            "jintianxiawusandiankaihuiyi",
            "womzdtkoujianba",
            "yihuirjian",
            "chongqingshizhangjiang",
            "bangwojianwangqiu",
            "jianyumaoqiule",
            "xi'anren",
            "nihaonihaonihao",
        ] {
            for n in (1..=phrase.len()).chain((1..phrase.len()).rev()) {
                let raw = &phrase[..n];
                let prefix = if n < 10 { "" } else { "项目" };
                let actual = cache.decode(&lexicon, raw, Some((&snapshot, prefix)));
                assert_eq!(
                    legacy.decode(&lexicon, raw, None),
                    decode(&lexicon, raw),
                    "legacy {raw}"
                );
                saved |= cache.0.as_ref().is_some_and(|c| c.start > 3);
                assert_eq!(
                    actual,
                    decode_ranked(&lexicon, raw, &snapshot, prefix),
                    "{raw}"
                );
            }
        }
        assert!(saved, "no reusable prefix was produced");
    }

    #[test]
    fn bounded_edge_selection_matches_stable_sort_with_duplicates_and_context() {
        let mut snapshot = RankingSnapshot::default();
        snapshot
            .links
            .insert(("准备".into(), "qu".into(), "取".into()), (3, 1));
        let paths = ["", "先", "我明天", "准备", "北京", "学校", "打", "去"].map(|text| Path {
            text: text.into(),
            reading: String::new(),
            events: vec![],
            score: 0,
            supplemental_score: 0,
            words: 0,
            abbreviated: 0,
        });
        let mut edges = Vec::new();
        for (text, end, score) in [
            ("取", 2, 0),
            ("区", 1, 0),
            ("曲", 2, 50),
            ("去", 2, -10),
            ("区", 2, 50),
            ("屈", 2, 50),
            ("曲", 2, 100),
            ("区", 2, 50),
            ("取", 2, -5),
            ("趣", 2, 100),
            ("去", 1, 10),
            ("区", 1, 500),
        ] {
            let mut edge = Choice::word(Candidate::new(text, "qu"), end, 100);
            edge.score = score;
            edges.push(edge);
        }
        add_object_edges(&Lexicon::builtin().unwrap(), "quxuexiao", 0, &mut edges);
        assert!(edges.iter().any(|e| e.events.len() > 1));
        for size in [1, 4, BEAM] {
            let paths = &paths[..size];
            for ranking in [None, Some((&snapshot, "今晚"))] {
                let reference = |edge: &Choice, path: &Path| {
                    ranking.map_or(0, |(s, prefix)| {
                        choice_bonus(
                            edge,
                            s,
                            if path.text.is_empty() {
                                prefix
                            } else {
                                &path.text
                            },
                        )
                    })
                };
                let mut expected: Vec<_> = edges.iter().collect();
                expected.sort_by_cached_key(|edge| {
                    let best = if ranking.is_some() {
                        edge.score + paths.iter().map(|p| reference(edge, p)).max().unwrap()
                    } else {
                        0
                    };
                    (edge.consumed, std::cmp::Reverse(best))
                });
                let mut seen = std::collections::HashMap::<usize, Vec<&Candidate>>::new();
                expected.retain(|edge| {
                    let kept = seen.entry(edge.consumed).or_default();
                    if kept.len() == EDGE_ALTERNATIVES || kept.contains(&&edge.candidate) {
                        return false;
                    }
                    kept.push(&edge.candidate);
                    true
                });
                let indexed = ranking.map(|(snapshot, prefix)| EdgeRanking::new(snapshot, prefix));
                let actual: Vec<_> = best_edges(&edges, paths, indexed.as_ref()).collect();
                assert_eq!(actual.len(), expected.len());
                for (entry, edge) in actual.iter().zip(expected) {
                    assert!(std::ptr::eq(entry.edge, edge));
                    for (index, path) in paths.iter().enumerate() {
                        assert_eq!(entry.bonuses[index], reference(edge, path));
                    }
                }
            }
        }
    }

    #[test]
    fn supplemental_ties_prefer_words_before_abbreviations_without_changing_legacy() {
        let path = |text: &str, reading: &str, words, abbreviated, supplemental_score| Path {
            text: text.to_owned(),
            reading: reading.to_owned(),
            events: Vec::new(),
            score: 0,
            supplemental_score,
            words,
            abbreviated,
        };
        // Same score: fewer words wins even with more abbreviated syllables.
        let fewer_words = path("z", "z", 2, 5, 100);
        let fewer_abbreviations = path("a", "a", 3, 0, 100);
        let mut final_paths = [fewer_abbreviations.clone(), fewer_words.clone()];
        final_paths.sort_by(supplemental_cmp);
        assert_eq!(final_paths[0].text, "z");

        // The exact comparator used for supplemental pruning keeps that path at
        // the beam boundary; legacy trimming still prefers fewer abbreviations.
        let mut starts: Vec<_> = (0..BEAM)
            .map(|i| path(&format!("a{i}"), "a", 3, 0, 100))
            .collect();
        starts.push(fewer_words);
        let mut legacy = starts.clone();
        trim(&mut legacy);
        assert!(!legacy.iter().any(|p| p.text == "z"));
        let mut graph = vec![starts, Vec::new()];
        let edge = Choice::word(Candidate::new("好", "hao"), 1, 100);
        supplemental_step(&mut graph, 0, &[edge]);
        assert_eq!(graph[1].len(), BEAM);
        assert_eq!(graph[1][0].text, "z好");

        // Score is still primary; remaining equal-score ties are deterministic.
        let mut ties = [
            path("b", "b", 2, 1, 100),
            path("a", "b", 2, 1, 100),
            path("a", "a", 2, 1, 100),
            path("z", "z", 2, 0, 100),
            path("high", "high", 9, 9, 101),
        ];
        ties.sort_by(supplemental_cmp);
        let actual: Vec<_> = ties
            .iter()
            .map(|p| (p.text.as_str(), p.reading.as_str()))
            .collect();
        assert_eq!(
            actual,
            [
                ("high", "high"),
                ("z", "z"),
                ("a", "a"),
                ("a", "b"),
                ("b", "b")
            ]
        );
    }

    #[test]
    fn supplemental_preserves_legacy_candidates_and_fixed_bounds() {
        let lexicon = Lexicon::builtin().unwrap();
        for raw in [
            "zheshism",
            "zhesm",
            "shenmeys",
            "womensr",
            "weixinxx",
            "jintianxx",
            "mingtiangz",
            "dakaisj",
            "jintianxw",
            "mingtiansb",
            "womenxx",
            "dakaidn",
            "shurufasz",
            "nihao",
            "nh",
            "s",
        ] {
            let mut old_states = 0;
            let old = decode_lanes(&lexicon, raw, &mut old_states, MIXED_DECODE_BUDGET, false);
            let mut states = 0;
            let new = decode_lanes(&lexicon, raw, &mut states, MIXED_DECODE_BUDGET, true);
            assert_eq!(states, old_states, "{raw}");
            assert!(states <= MIXED_DECODE_BUDGET);
            for c in &old {
                assert!(
                    new.iter().any(|n| n.candidate == c.candidate
                        && n.consumed == c.consumed
                        && n.events == c.events
                        && n.score == c.score
                        && n.abbreviated == c.abbreviated),
                    "{raw}: {c:?}"
                );
            }
            assert!(new.len() <= old.len() + BEAM, "{raw}");
            let whole = lexicon.exact_choices(raw).len()
                + lexicon.initial_choices(raw).len()
                + lexicon.single_initial_choices(raw).len()
                + lexicon
                    .mixed_prefix_choices(raw, &mut 0, MIXED_DECODE_BUDGET)
                    .iter()
                    .filter(|c| c.consumed == raw.len())
                    .count();
            assert!(
                new.iter().filter(|c| c.consumed == raw.len()).count() <= whole + BEAM * 2,
                "{raw}"
            );
        }
        let mut states = 0;
        assert!(
            decode_with_budget(&lexicon, &"s".repeat(129), &mut states, MIXED_DECODE_BUDGET)
                .is_empty()
        );
        assert_eq!(states, 0);
    }

    #[test]
    fn decode_shares_one_instrumented_mixed_budget_and_preserves_exact_initials() {
        let lexicon = Lexicon::builtin().unwrap();
        for raw in ["shenmeys".to_owned(), "shi".repeat(42), "s".repeat(128)] {
            let mut expanded = 0;
            decode_with_budget(&lexicon, &raw, &mut expanded, MIXED_DECODE_BUDGET);
            assert!(expanded <= MIXED_DECODE_BUDGET, "{raw}: {expanded}");
            let mut exhausted = 0;
            decode_with_budget(&lexicon, &raw, &mut exhausted, 7);
            assert_eq!(exhausted, 7, "{raw}");
        }
        for (raw, expected) in [("nihao", "你好"), ("nh", "你好")] {
            let choices = decode_with_budget(&lexicon, raw, &mut 0, 0);
            assert!(choices
                .iter()
                .any(|c| c.candidate.text == expected && c.consumed == raw.len()));
        }
    }

    #[test]
    fn mixed_rejects_missing_initials_partial_syllables_and_false_boundaries() {
        let lexicon = Lexicon::from_tsv("shen'me'yi'si\t什么意思\t100").unwrap();
        for raw in [
            "shenme",
            "shenmey",
            "shenmeyi",
            "sheme ys",
            "shenme!ys",
            "'shenmeys",
            "shen''meys",
            "she'nmeys",
            "shen'm'eys",
            "shenme'yi'sh",
        ] {
            assert!(
                !decode(&lexicon, raw)
                    .iter()
                    .any(|c| c.candidate.text == "什么意思"),
                "{raw}"
            );
        }
        for raw in ["shenmeys", "shen'me'y's", "shenmeys'"] {
            let choices = decode(&lexicon, raw);
            assert_eq!(choices[0].candidate.text, "什么意思", "{raw}");
            assert_eq!(choices[0].consumed, raw.len());
        }
    }

    #[test]
    fn every_full_initial_product_is_matched_without_storing_products() {
        let lexicon = Lexicon::from_tsv("shen'me'yi'si\t什么意思\t100").unwrap();
        for mask in 0..16 {
            let raw: String = ["shen", "me", "yi", "si"]
                .iter()
                .enumerate()
                .map(|(i, s)| if mask & (1 << i) == 0 { *s } else { &s[..1] })
                .collect();
            assert_eq!(
                decode(&lexicon, &raw)[0].candidate.text,
                "什么意思",
                "{raw}"
            );
        }
    }
}
