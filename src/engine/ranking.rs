//! Pure ordering operations shared by activation memory and the local store.
use super::{PromotionEvent, RankingCandidate, RankingOrder};
use serde::{Deserialize, Serialize};
use std::borrow::Borrow;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::OnceLock;

// String tuples cannot borrow an equivalent tuple of &str directly.
// A shared view lets speculative lookups use slices without allocating.
// Hash exactly the same two- or three-element tuple as the stored key.
trait HistoryKey {
    fn fields(&self) -> (Option<&str>, &str, &str);
}

impl<S: AsRef<str>> HistoryKey for (S, S) {
    fn fields(&self) -> (Option<&str>, &str, &str) {
        (None, self.0.as_ref(), self.1.as_ref())
    }
}

impl<S: AsRef<str>> HistoryKey for (S, S, S) {
    fn fields(&self) -> (Option<&str>, &str, &str) {
        (Some(self.0.as_ref()), self.1.as_ref(), self.2.as_ref())
    }
}

impl Hash for dyn HistoryKey + '_ {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self.fields() {
            (None, reading, text) => (reading, text).hash(state),
            (Some(left), reading, text) => (left, reading, text).hash(state),
        }
    }
}

impl PartialEq for dyn HistoryKey + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.fields() == other.fields()
    }
}
impl Eq for dyn HistoryKey + '_ {}

impl<'a> Borrow<dyn HistoryKey + 'a> for (String, String) {
    fn borrow(&self) -> &(dyn HistoryKey + 'a) {
        self
    }
}

impl<'a> Borrow<dyn HistoryKey + 'a> for (String, String, String) {
    fn borrow(&self) -> &(dyn HistoryKey + 'a) {
        self
    }
}

/// Personal word identity is canonical reading plus unprojected dictionary text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecentWord {
    pub pinyin: String,
    pub text: String,
    pub sequence: u64,
}

/// Bounded successful-selection evidence, not a saved host paragraph.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WordLink {
    pub prefix: String,
    pub pinyin: String,
    pub text: String,
    pub count: u32,
    pub sequence: u64,
}

/// Explicit actions are scoped to a canonical reading and word.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidatePreference {
    Pin,
    Lower,
    Hide,
}

type PreferenceMap = HashMap<String, HashMap<String, CandidatePreference>>;

#[derive(Clone, Debug, Default)]
pub struct RankingSnapshot {
    pub sequence: u64,
    pub(crate) preferences: PreferenceMap,
    // A snapshot is immutable during input. Build each script index only
    // when it is actually used, and share it between sessions.
    pub(crate) projected_preferences: [OnceLock<PreferenceMap>; 2],
    pub words: HashMap<(String, String), (u32, u64)>,
    pub links: HashMap<(String, String, String), (u32, u64)>,
    pub(crate) recent_choices: HashMap<String, (String, u64, u32)>,
}

/// A two-character prefilter for the many speculative boundaries in one
/// decode. Any matching suffix must end with the last character of the
/// prefix, and the word must start with the same character. A set bit
/// always falls back to the full text, reading and suffix lookup.
pub(super) struct EdgeRanking<'a> {
    pub snapshot: &'a RankingSnapshot,
    pub prefix: &'a str,
    links: Option<Box<[u64; 256]>>,
}

impl<'a> EdgeRanking<'a> {
    pub fn new(snapshot: &'a RankingSnapshot, prefix: &'a str) -> Self {
        // Bound the scan even for a sparse caller-supplied map. A normal
        // 8192-link dictionary fits in a table with capacity below 16384.
        let links =
            (!snapshot.links.is_empty() && snapshot.links.capacity() <= 16_384).then(|| {
                let mut rows = Box::new([0u64; 256]);
                for (left, _, right) in snapshot.links.keys() {
                    if let Some((index, bit)) = Self::slot(left, right) {
                        rows[index] |= bit;
                    }
                }
                rows
            });
        Self {
            snapshot,
            prefix,
            links,
        }
    }

    fn slot(left: &str, right: &str) -> Option<(usize, u64)> {
        let last = left.chars().next_back()? as usize;
        let first = right.chars().next()? as u32;
        Some((last & 255, 1u64 << ((first ^ (first >> 6)) & 63)))
    }

    pub fn link_bonus(&self, prefix: &str, pinyin: &str, text: &str) -> i64 {
        if let Some(rows) = &self.links {
            if let Some((index, bit)) = Self::slot(prefix, text) {
                if rows[index] & bit == 0 {
                    return phrase_link_bonus(prefix, text) + public_link_bonus(prefix, text);
                }
            }
        }
        self.snapshot.link_bonus(prefix, pinyin, text)
    }
}

impl RankingSnapshot {
    fn reading(candidate: &super::Candidate) -> &str {
        candidate
            .comment
            .strip_prefix(super::Candidate::SPELLING_PREFIX)
            .or_else(|| {
                candidate
                    .comment
                    .strip_prefix(super::Candidate::COMPLETION_PREFIX)
            })
            .unwrap_or(&candidate.comment)
    }

    pub(crate) fn preference(&self, candidate: &super::Candidate) -> Option<CandidatePreference> {
        self.preferences
            .get(&candidate.text)?
            .get(Self::reading(candidate))
            .copied()
    }

    pub(super) fn visible_preference(
        &self,
        script: crate::ChineseScript,
        candidate: &super::Candidate,
    ) -> Option<CandidatePreference> {
        self.preference_for(script, &candidate.text, Self::reading(candidate))
    }

    pub(super) fn preference_for(
        &self,
        script: crate::ChineseScript,
        text: &str,
        reading: &str,
    ) -> Option<CandidatePreference> {
        if self.preferences.is_empty() {
            return None;
        }
        if let Some(&exact) = self.preferences.get(text).and_then(|p| p.get(reading)) {
            return Some(exact);
        }
        // Hiding 处理 must also suppress the row 處理 when it displays as
        // the same word. Compare only in the active script: 發 and 髮 are
        // still distinct in Traditional. Keep learning on the original row.
        let index = usize::from(script == crate::ChineseScript::Traditional);
        let by_reading = self.projected_preferences[index].get_or_init(|| {
            use CandidatePreference::{Hide, Lower, Pin};
            let mut map = PreferenceMap::new();
            for (source, preferences) in &self.preferences {
                let display = script.convert(source);
                for (pinyin, &action) in preferences {
                    map.entry(pinyin.clone())
                        .or_default()
                        .entry(display.clone())
                        .and_modify(|old| {
                            // Explicit identities won above. For other aliases
                            // resolve collisions independently of hash order.
                            *old = match (*old, action) {
                                (Hide, _) | (_, Hide) => Hide,
                                (Lower, _) | (_, Lower) => Lower,
                                _ => Pin,
                            }
                        })
                        .or_insert(action);
                }
            }
            map
        });
        // Most candidates have no managed reading. Avoid converting them.
        by_reading.get(reading)?.get(&script.convert(text)).copied()
    }

    pub fn word_bonus(&self, pinyin: &str, text: &str) -> i64 {
        if self.words.is_empty() {
            return 0;
        }
        self.words
            .get(&(pinyin, text) as &dyn HistoryKey)
            .map_or(0, |&(count, last)| {
                let (preference, competing, latest_count) = self.recent_choices.get(pinyin).map_or(
                    (0, 0, count),
                    |(selected, sequence, latest)| {
                        let strength = recency(self.sequence, *sequence, 256);
                        if selected == text {
                            (strength, 0, count)
                        } else {
                            (0, strength, *latest)
                        }
                    },
                );
                // Repeated multi-character selections can outweigh a generic
                // frequency prior even after the recency window has expired.
                let habit = if text.chars().nth(1).is_some() {
                    // Only damp the excess over a recently chosen homophone.
                    // Equal histories must still let the matching context win.
                    let prior = |n: u32| i64::from(n.max(1).ilog2().min(5)) * 224;
                    let excess = (prior(count) - prior(latest_count)).max(0);
                    prior(count) - excess * competing / 256
                } else {
                    0
                };
                habit + count_bonus(count, 32) + recency(self.sequence, last, 320) + preference
            })
    }

    /// Explicit selections of exactly this reading with this text. Unlike
    /// `word_bonus` this is evidence, not a decaying score.
    pub fn learned_count(&self, pinyin: &str, text: &str) -> u32 {
        self.words
            .get(&(pinyin, text) as &dyn HistoryKey)
            .map_or(0, |&(count, _)| count)
    }

    pub(crate) fn index_recent_choices(&mut self, recent: &[RecentWord]) {
        self.recent_choices.clear();
        // RecentWord order is commit/event order. Later entries win a tie
        // within one commit, independent of HashMap iteration order.
        for word in recent.iter().filter(|word| word.sequence != 0) {
            let count = self
                .words
                .get(&(&word.pinyin, &word.text) as &dyn HistoryKey)
                .map_or(1, |v| v.0);
            let choice = self
                .recent_choices
                .entry(word.pinyin.clone())
                .or_insert_with(|| (word.text.clone(), word.sequence, count));
            if word.sequence >= choice.1 {
                *choice = (word.text.clone(), word.sequence, count);
            }
        }
    }

    pub fn link_bonus(&self, prefix: &str, pinyin: &str, text: &str) -> i64 {
        self.phrase_bonus(prefix, pinyin, text) + public_link_bonus(prefix, text)
    }

    // Includes personal links and explicit phrase rules. Excludes the
    // much weaker two-character adjacency shared by unrelated phrases.
    pub(super) fn phrase_bonus(&self, prefix: &str, pinyin: &str, text: &str) -> i64 {
        phrase_link_bonus(prefix, text) + self.personal_link_bonus(prefix, pinyin, text)
    }

    pub(super) fn personal_link_bonus(&self, prefix: &str, pinyin: &str, text: &str) -> i64 {
        if self.links.is_empty() || prefix.is_empty() {
            return 0;
        }
        let prefix = han_suffix(prefix);
        if prefix.is_empty() {
            return 0;
        }
        // Confirmed words may follow an arbitrary verified host prefix. Match
        // a saved word suffix there without persisting longer host passages.
        // Small histories are common on first use. A bounded scan avoids
        // allocating three strings per suffix for every speculative edge.
        if self.links.len() <= 32 {
            self.links
                .iter()
                .filter(|((left, reading, word), _)| {
                    !left.is_empty() && word == text && reading == pinyin && prefix.ends_with(left)
                })
                .map(|(_, &(count, last))| {
                    count_bonus(count, 48) + recency(self.sequence, last, 96)
                })
                .max()
                .unwrap_or(0)
        } else {
            prefix
                .char_indices()
                .filter_map(|(offset, _)| {
                    self.links
                        .get(&(&prefix[offset..], pinyin, text) as &dyn HistoryKey)
                        .map(|&(count, last)| {
                            count_bonus(count, 48) + recency(self.sequence, last, 96)
                        })
                })
                .max()
                .unwrap_or(0)
        }
    }

    /// Rank only an existing longer dictionary row. The typed portion and
    /// its reading must agree, and only an exact retained link may promote
    /// the remainder. A frequent final word alone is not such a link.
    pub(super) fn continuation_bonus(
        &self,
        leading: &super::Candidate,
        reading: &str,
        text: &str,
        script: crate::ChineseScript,
    ) -> i64 {
        if self.links.is_empty() {
            return 0;
        }
        let Some(tail) = text.strip_prefix(&leading.text) else {
            return 0;
        };
        let Some(pinyin) = reading
            .strip_prefix(&leading.comment)
            .and_then(|s| s.strip_prefix('\''))
        else {
            return 0;
        };
        let prefix = han_suffix(&leading.text);
        if prefix.is_empty()
            || matches!(
                self.preference_for(script, tail, pinyin),
                Some(CandidatePreference::Hide | CandidatePreference::Lower)
            )
        {
            return 0;
        }
        self.links
            .get(&(prefix, pinyin, tail) as &dyn HistoryKey)
            .map_or(0, |&(count, last)| {
                count_bonus(count, 48) + recency(self.sequence, last, 96)
            })
    }
}

/// Project-curated conversation prior, not measured corpus frequency. Exact
/// reading/text identities avoid transferring preference to unrelated readings.
/// Keep this small, sorted list separate from user evidence and source weights.
pub(crate) fn dialogue_bonus(pinyin: &str, text: &str) -> i64 {
    if DIALOGUE_PAIRS.binary_search(&(pinyin, text)).is_ok() {
        128
    } else if COMMON_COLLOCATIONS.binary_search(&(pinyin, text)).is_ok() {
        // These ordinary chunks are present in the broad fallback lexicon,
        // where a uniform weight does not distinguish them from names and
        // other homophones. This bounded preference is not a source frequency.
        512
    } else {
        0
    }
}

const COMMON_COLLOCATIONS: &[(&str, &str)] = &[
    ("bing'bu'shi", "并不是"),
    ("bing'mei'you", "并没有"),
    ("bu'tong'de", "不同的"),
    ("bu'xu'yao", "不需要"),
    ("chang'jian'de", "常见的"),
    ("chang'yong'de", "常用的"),
    ("dang'qian'de", "当前的"),
    ("er'bu", "而不"),
    ("er'bu'shi", "而不是"),
    ("he'shi'de", "合适的"),
    ("jin'tian'de", "今天的"),
    ("kao'hou", "靠后"),
    ("kao'qian", "靠前"),
    ("ke'yi'de", "可以的"),
    ("ming'tian'de", "明天的"),
    ("mo'ren'de", "默认的"),
    ("shi'zhe'yang'de", "是这样的"),
    ("ta'men'zai", "他们在"),
    ("wo'men'zai", "我们在"),
    ("xian'qu", "先去"),
    ("xian'shi'de", "显示的"),
    ("xian'you'de", "现有的"),
    ("xian'zai'de", "现在的"),
    ("xian'zuo", "先做"),
    ("xiang'guan'de", "相关的"),
    ("ye'bu'shi", "也不是"),
    ("ye'mei'you", "也没有"),
    ("you'guan'de", "有关的"),
    ("yuan'lai'de", "原来的"),
    ("zai'hou'mian", "在后面"),
    ("zai'na'bian", "在那边"),
    ("zai'qian'mian", "在前面"),
    ("zai'zhe'li", "在这里"),
    ("zhe'bu'shi", "这不是"),
    ("zhe'jiu'shi", "这就是"),
    ("zhe'shi'shen'me", "这是什么"),
    ("zhe'shi'yi'ge", "这是一个"),
    ("zhe'shi'yin'wei", "这是因为"),
    ("zhe'ye'shi", "这也是"),
    ("zhi'qian'de", "之前的"),
    ("zui'jin'de", "最近的"),
    ("zui'xin'de", "最新的"),
];

pub(crate) const DIALOGUE_PAIRS: &[(&str, &str)] = &[
    ("bao'qian", "抱歉"),
    ("bu'hao'yi'si", "不好意思"),
    ("dan'shi", "但是"),
    ("dian'hua", "电话"),
    ("er'qie", "而且"),
    ("fa'song", "发送"),
    ("fang'bian", "方便"),
    ("gan'jue", "感觉"),
    ("gao'xing", "高兴"),
    ("gong'zuo", "工作"),
    ("hao'de", "好的"),
    ("hui'fu", "回复"),
    ("ji'hua", "计划"),
    ("jin'tian", "今天"),
    ("jue'de", "觉得"),
    ("ke'yi", "刻意"),
    ("ke'yi", "可以"),
    ("ke'yi", "可疑"),
    ("lian'xi", "联系"),
    ("ma'fan", "麻烦"),
    ("mei'shi", "没事"),
    ("ming'bai", "明白"),
    ("ming'tian", "明天"),
    ("peng'you", "朋友"),
    ("qing'wen", "请问"),
    ("que'ren", "确认"),
    ("ran'hou", "然后"),
    ("ru'guo", "如果"),
    ("shen'me", "什么"),
    ("shi'jian", "事件"),
    ("shi'jian", "实践"),
    ("shi'jian", "时间"),
    ("shi'jie", "世界"),
    ("shi'jie", "师姐"),
    ("shi'jie", "时节"),
    ("shi'qing", "事情"),
    ("shi'shi", "事实"),
    ("shi'shi", "实时"),
    ("shi'shi", "试试"),
    ("shou'dao", "收到"),
    ("shou'ji", "手机"),
    ("shui'jiao", "睡觉"),
    ("sui'ran", "虽然"),
    ("suo'yi", "所以"),
    ("wei'shen'me", "为什么"),
    ("wen'ti", "问题"),
    ("xi'huan", "喜欢"),
    ("xi'wang", "希望"),
    ("xiao'xi", "消息"),
    ("xie'xie", "谢谢"),
    ("xu'yao", "需要"),
    ("yi'jing", "一经"),
    ("yi'jing", "已经"),
    ("yi'jing", "意境"),
    ("yi'qi", "一起"),
    ("yi'xia", "一下"),
    ("yi'yi", "一一"),
    ("yi'yi", "异议"),
    ("yi'yi", "意义"),
    ("yin'wei", "因为"),
    ("zai'jian", "再见"),
    ("zen'me", "怎么"),
    ("zhi'dao", "知道"),
];

fn count_bonus(count: u32, scale: i64) -> i64 {
    if count == 0 {
        0
    } else {
        i64::from(32 - count.min(8192).leading_zeros()) * scale
    }
}

fn recency(now: u64, last: u64, maximum: i64) -> i64 {
    if last == 0 {
        0
    } else {
        maximum.saturating_sub((now.saturating_sub(last) / 4).min(maximum as u64) as i64)
    }
}

pub fn short_suffix(text: &str) -> String {
    han_suffix(text).to_owned()
}

fn han_suffix(text: &str) -> &str {
    let start = text
        .char_indices()
        .rev()
        .take(4)
        .take_while(|(_, c)| is_han(*c))
        .last()
        .map_or(text.len(), |(i, _)| i);
    &text[start..]
}

pub fn is_han(c: char) -> bool {
    matches!(c as u32, 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff
        | 0x20000..=0x2a6df | 0x2a700..=0x2b73f | 0x2b740..=0x2b81f
        | 0x2b820..=0x2ceaf | 0x2ceb0..=0x2ebef | 0x2ebf0..=0x2ee5f
        | 0x2f800..=0x2fa1f | 0x30000..=0x3134f | 0x31350..=0x323af)
}

// Small, bounded collocation priors. Never promote a place or a particle
// in isolation. The previous token can itself be a compound ("我要去").
fn is_city(s: &str) -> bool {
    matches!(
        s,
        "北京"
            | "上海"
            | "广州"
            | "深圳"
            | "西安"
            | "杭州"
            | "南京"
            | "成都"
            | "武汉"
            | "天津"
            | "重庆"
            | "长沙"
            | "青岛"
            | "苏州"
            | "大连"
            | "厦门"
    )
}

/// Hard-coded collocation rules that attest a phrase boundary on their own.
/// Personal word links only add score (`link_bonus`) and never attest.
pub(crate) fn phrase_rule(prefix: &str, text: &str) -> bool {
    phrase_link_bonus(prefix, text) > 0
        // A location can be one lexical event (在西安) or two (在 | 西安).
        // Reuse the same city/activity evidence without changing the score.
        || prefix
            .strip_prefix('在')
            .is_some_and(|city| is_city(city) && phrase_link_bonus(city, text) > 0)
}

fn payment_context(prefix: &str) -> bool {
    let subject = prefix
        .strip_suffix("已经")
        .or_else(|| prefix.strip_suffix('已'))
        .unwrap_or(prefix);
    ["贷款", "账单", "还款", "借款", "信用卡", "付款"]
        .iter()
        .any(|w| subject.ends_with(w))
}

/// Person nouns shared by ordinary ranking and the optional spelling
/// proposal. These words alone do not establish a phrase boundary.
pub(super) fn person_subject(text: &str) -> bool {
    matches!(
        text,
        "我们"
            | "你们"
            | "他们"
            | "她们"
            | "大家"
            | "朋友"
            | "老师"
            | "学生"
            | "同学"
            | "同事"
            | "孩子"
            | "家人"
            | "爸爸"
            | "妈妈"
            | "医生"
            | "客户"
            | "经理"
            | "队友"
            | "教练"
            | "客人"
    )
}

fn activity(text: &str) -> bool {
    matches!(
        text,
        "上课"
            | "休息"
            | "请假"
            | "开会"
            | "加班"
            | "出差"
            | "考试"
            | "学习"
            | "上班"
            | "下班"
            | "工作"
            | "吃饭"
            | "睡觉"
            | "见面"
            | "运动"
    )
}

fn timed_activity(text: &str) -> bool {
    if let Some(word) = text.strip_prefix('在') {
        return activity(word);
    }
    // All temporal markers in this rule are two Han characters.
    text.get(.."正在".len()).is_some_and(|time| {
        let rest = &text[time.len()..];
        (time == "正在" || time_word(time))
            && (activity(rest) || matches!(rest, "去" | "来" | "回"))
    })
}

fn time_word(text: &str) -> bool {
    matches!(
        text,
        "今晚" | "明晚" | "昨晚" | "今天" | "明天" | "昨天" | "后天" | "周末"
    )
}

pub(super) fn subject_time(text: &str) -> bool {
    text.strip_prefix(['我', '你', '他', '她'])
        .is_some_and(|rest| time_word(rest.strip_prefix('们').unwrap_or(rest)))
}

// An isolated vowel can be a syllable with a missing initial. Require
// evidence on both sides before suggesting an insertion instead of deletion.
pub(super) fn clause_syllable(
    left: &str,
    right: &str,
    right_reading: &str,
) -> Option<(&'static str, char)> {
    let begins = |words: &[&str]| words.iter().any(|w| right.starts_with(w));
    if time_word(left)
        && begins(&[
            "天气", "安排", "会议", "计划", "工作", "日程", "活动", "课程", "比赛", "行程",
        ])
    {
        return Some(("de", '的'));
    }
    if matches!(
        left,
        "请帮" | "能帮" | "麻烦帮" | "可以帮" | "请你帮" | "能不能帮"
    ) && begins(&[
        "打开", "关闭", "确认", "修改", "检查", "查询", "保存", "打印", "查找", "下载", "发送",
        "转发", "预订", "联系", "看看", "处理",
    ]) {
        return Some(("wo", '我'));
    }
    if left.strip_suffix(['想', '要']).is_some_and(|subject| {
        matches!(subject, "我" | "你" | "他" | "她") || person_subject(subject)
    }) && right.starts_with('一')
        && spelling_link_bonus("买", right, right_reading) > 0
    {
        return Some(("mai", '买'));
    }
    None
}

// Score only a proposed repair. Do not grant a new boundary to the
// ordinary decoder or let personal history attest an unrelated phrase.
pub(super) fn spelling_link_bonus(left: &str, right: &str, reading: &str) -> i64 {
    let prefix = left
        .strip_prefix(['我', '你', '他', '她'])
        .filter(|rest| *rest == "先")
        .unwrap_or(left);
    let mut bonus = phrase_link_bonus(prefix, right);
    // Recognize an already attested object behind a measure phrase, e.g.
    // 想买 | 一部新手机. Match both text and syllables, never rewrite them.
    if right.starts_with('一') {
        for (quantity, syllables) in [
            ("一部", "yi'bu'"),
            ("一台", "yi'tai'"),
            ("一本", "yi'ben'"),
            ("一辆", "yi'liang'"),
            ("一张", "yi'zhang'"),
            ("一个", "yi'ge'"),
        ] {
            let (Some(noun), Some(pronunciation)) = (
                right.strip_prefix(quantity),
                reading.strip_prefix(syllables),
            ) else {
                continue;
            };
            let (noun, pronunciation) = noun
                .strip_prefix('新')
                .zip(pronunciation.strip_prefix("xin'"))
                .unwrap_or((noun, pronunciation));
            if super::decoder::object_pair_suffix(left, pronunciation, noun) {
                bonus = bonus.max(384);
            }
            break;
        }
    }
    bonus
}

// An invitation ending in 吧 refers to a specific place. Both the
// fused verb (见面吧) and the split form (集合 | 吧) carry this cue.
pub(super) fn invitation_bonus(place: &str, action: &str) -> i64 {
    if matches!(action, "见面" | "集合" | "吃饭" | "开会")
        && (place.ends_with("那里") || place.ends_with("那儿"))
    {
        896
    } else {
        0
    }
}

fn phrase_link_bonus(prefix: &str, text: &str) -> i64 {
    let Some(last) = prefix.chars().next_back() else {
        return 0;
    };
    let follows = |words: &[&str]| words.iter().any(|word| prefix.ends_with(word));
    // The incoming beam may still contain the motion verb, while the final
    // learning events can split 去 | 西安. Accept either precise boundary.
    let destination = || prefix.strip_prefix('去').is_some_and(is_city);
    match text {
        // Keep the same boundary evidence across 学生 | 正在上课 and
        // 学生 | 正在 | 上课. Without the former, the whole activity is
        // pruned and a split homophone such as 正在 | 尚可 survives.
        _ if matches!(text.len(), 9 | 12) && timed_activity(text) && person_subject(prefix) => 896,
        _ if prefix == "同事" && (time_word(text) || text == "正在") => 704,
        _ if matches!(last, '天' | '晚' | '末' | '在')
            && activity(text)
            && (time_word(prefix)
                || subject_time(prefix)
                || prefix.ends_with("正在")
                || prefix.strip_suffix('在').is_some_and(person_subject)) =>
        {
            768
        }
        "尚可" if follows(&["情况", "成绩", "质量", "表现", "效果", "状态", "水平"]) => {
            896
        }
        "上课" if follows(&["开始", "一起", "准备", "继续"]) => 896,
        "吗" if prefix.ends_with("上课") => 896,
        "参加" | "使用" | "进行" | "出发" | "打开" | "上线" | "处理" | "支持" | "需要" | "发生"
        | "发布" | "开始" | "进入" | "工作" | "上课"
            if prefix == "同时" =>
        {
            640
        }
        // Sequence adverbs and time expressions followed by an action can
        // straddle different dictionary edges (去 / 去吃饭 / 去吃饭吧).
        "下班" | "听我" | "喝点" | "喝点水" | "喝" | "听" | "做" | "见面" | "说吧" | "吃点饭"
        | "吃点东西"
            if last == '先' =>
        {
            1536
        }
        "看看" if last == '先' => 1792,
        // Confusable readings in correspondence and reports. Only score
        // the matching sense when the current Han suffix supports it.
        "逾期" if payment_context(prefix) => 896,
        "预期" if follows(&["超出", "符合", "达到", "低于", "高于", "市场"]) => 640,
        "语气" if follows(&["说话", "说话的", "他的", "她的", "委婉的", "严肃的"]) => {
            768
        }
        "反映" if follows(&["如实", "真实", "客观", "充分", "群众", "用户"]) => 768,
        "反应" if follows(&["化学", "过敏", "不良", "正常", "连锁"]) => 640,
        "纪录" if follows(&["打破", "刷新", "世界", "全国", "赛会", "创造"]) => 896,
        "记录" if follows(&["会议", "通话", "聊天", "操作", "访问", "历史"]) => 640,
        "实施" if follows(&["开始", "组织", "正式", "计划", "具体"]) => 832,
        "事实" if follows(&["客观", "尊重", "查明", "基本"]) => 640,
        "实时" if follows(&["开启", "支持", "提供"]) => 896,
        "文件" if follows(&["打开", "保存", "关闭", "下载", "发送", "上传"]) => 1152,
        "电脑" | "手机" | "网站" | "网页" | "软件" if follows(&["打开", "关闭"]) => {
            1152
        }
        // Choosing a venue and describing a hanging object share xuan'zai.
        // Keep both readings available; score only the adjoining evidence.
        "选在"
            if matches!(
                prefix,
                "我们" | "你们" | "他们" | "大家" | "活动" | "会议" | "聚会" | "地点" | "时间"
            ) =>
        {
            640
        }
        "哪里" | "哪儿" if follows(&["选在", "选择", "定在", "约在", "安排在"]) => {
            896
        }
        "这里" | "这儿" | "那里" | "那儿"
            if follows(&["选在", "选择", "定在", "约在", "安排在"]) =>
        {
            704
        }
        "心头" | "门口" | "空中" | "半空" | "半空中" | "头顶" | "头上" | "上方" | "上面"
        | "左边" | "右边" | "中间" | "墙上" | "肩上" | "肩头"
            if prefix.ends_with("悬在") =>
        {
            960
        }
        // A yes/no question or an invitation refers to a specific location.
        // Handle both cuts of 在那里 | 吗 and 在 | 那里吗.
        "那里吗" | "那儿吗" | "那里吧" | "那儿吧" if last == '在' => 1024,
        "吗" | "吧" | "等你" | "等我" if follows(&["那里", "那儿"]) => 896,
        "上班" | "工作"
            if matches!(
                prefix,
                "我们在哪里"
                    | "你在哪里"
                    | "你们在哪里"
                    | "我们在哪儿"
                    | "你在哪儿"
                    | "你们在哪儿"
                    | "我在那里"
                    | "我在那儿"
            ) =>
        {
            384
        }
        "在哪里" | "在哪儿" if follows(&["请问", "请问你", "请问您"]) => 1024,
        // Courtesy prefix in a closing line: 请予以 | 确认.
        "确认" | "确认一下" | "考虑" if prefix.ends_with("请予以") => 1024,
        // A spoken instruction ending on the action: 到楼下 | 给我打电话.
        "给我打电话" | "打电话" if prefix.ends_with("到楼下") => 1024,
        // Progress report: 已完成 | 初稿, 已完成 | 测试.
        "初稿" | "测试" if prefix.ends_with("已完成") => 1024,
        "点饭" | "点东西" | "点儿" if last == '吃' => 1280,
        "接人" if last == '去' => 960,
        "捡" | "捡球" | "捡垃圾" | "取" if last == '去' => 1152,
        "去" if last == '球' => 896,
        "点水" | "水" if last == '喝' => 1152,
        _ if text.starts_with('去')
            && (time_word(prefix)
                || subject_time(prefix)
                || matches!(
                    prefix,
                    "先" | "小李" | "小王" | "小陈" | "小张" | "李明" | "小明"
                )) =>
        {
            1408
        }
        _ if text.starts_with('先') && (prefix.ends_with("现在") || prefix.ends_with("正在")) => {
            704
        }
        "吃饭" | "吃饭吧" | "上班" | "下班" | "睡觉" | "学校" | "医院" | "看看" | "开会"
            if prefix.ends_with("先去") =>
        {
            448
        }
        "到" | "去" if is_city(prefix) => 1664,
        "探亲" | "出游" | "访友" if destination() || is_city(prefix) => 1792,
        "玩" | "看看" | "出差" | "旅游" if destination() => 1792,
        "出差" | "旅行" | "旅游" | "度假" | "开会" | "工作" | "上班" | "出发" | "转机" | "出行"
        | "玩" | "看看"
            if is_city(prefix) =>
        {
            1152
        }
        // 现在 / 正在 describe time or aspect, not a location. Do the city
        // lookup once on this hot path, after the action-specific rules.
        _ if is_city(text) => {
            if prefix.ends_with("现在") || prefix.ends_with("正在") {
                0
            } else if prefix == "去" && text == "西安" {
                1664
            } else if prefix == "到"
                || prefix.strip_suffix('到').is_some_and(is_city)
                || prefix.ends_with("我在")
            {
                1408
            } else if matches!(last, '去' | '在' | '从' | '回' | '赴' | '往' | '离' | '住')
                || ["来到", "到达", "飞到", "回到", "搬到", "抵达"]
                    .iter()
                    .any(|s| prefix.ends_with(s))
            {
                448
            } else {
                0
            }
        }
        // Prefer plausible adjacent words before the beam is pruned. Larger
        // values offset a word boundary when a rarer homophone spans it.
        "到家" | "到家了" | "到家没" | "到家了吗" | "到公司" | "到学校" | "到了" | "回家了"
            if matches!(last, '我' | '你' | '他' | '她' | '们' | '刚') =>
        {
            1600
        }
        "今天" | "昨天" | "明天" if matches!(last, '我' | '你' | '他' | '她') => 960,
        "到" | "到了" | "到家" if prefix.ends_with("今天") || prefix.ends_with("明天") => {
            768
        }
        "没" | "了没" | "了吗" if prefix.ends_with("到家") || prefix.ends_with("吃饭") => {
            1856
        }
        "见" | "见吧" | "见面" | "见面吧"
            if matches!(last, '口' | '站' | '厅' | '院' | '楼' | '场' | '店') =>
        {
            1536
        }
        "吧" if last == '见' => 1920,
        "本州" if prefix.ends_with("日本") => 1024,
        "例会"
            if [
                "项目", "部门", "团队", "每周", "周一", "召开", "参加", "工作",
            ]
            .iter()
            .any(|s| prefix.ends_with(s)) =>
        {
            1280
        }
        "评审会" | "讨论会" | "例会" | "晨会" | "周会" if last == '开' => 1536,
        "改到" | "提前到" | "推迟到" if matches!(last, '议' | '会' | '试' | '间' | '程' | '动') => {
            1088
        }
        "上午" | "下午" | "明天" | "周一" | "下周" if prefix.ends_with("改到") => 576,
        "收到邮件" | "收到通知" | "收到消息" | "收到回复" | "收到后"
            if matches!(last, '在' | '已' | '请' | '未') =>
        {
            1152
        }
        "邮件" | "通知" | "消息" | "回复" | "附件" if prefix.ends_with("收到") => 960,
        "受到" if prefix.ends_with("可能会") || prefix.ends_with("将会") => 704,
        "语言模型" | "数据模型" if last == '大' => 1408,
        "背景" if follows(&["图片", "图片的", "桌面", "照片", "照片的", "项目的", "页面"]) => {
            768
        }
        "背景" if matches!(last, '换' | '改') || prefix.ends_with("设置") => 256,
        "伤害" | "影响" | "损失" if prefix.ends_with("受到") || prefix.ends_with("造成") => {
            1280
        }
        "再聊" | "再说" | "再见" if prefix.ends_with("明天") || prefix.ends_with("下次") => {
            640
        }
        // A spoken closing particle after a finished action or a standing
        // phrase: 下班呀, 好的吧, 工作哦.
        "呀" | "啦" | "呢" | "嘛" | "啊" | "吧" | "哦" | "噢" | "喔"
            if [
                "下班",
                "上班",
                "谢谢",
                "好的",
                "可以",
                "回来",
                "到家",
                "吃饭",
                "知道",
                "没事",
                "干什么",
                "睡觉",
                "走了",
                "工作",
                "好",
                "行",
                "对",
                "来",
                "去",
                "走",
                "是",
            ]
            .iter()
            .any(|ending| prefix.ends_with(ending)) =>
        {
            384
        }
        _ => text
            .strip_suffix('吧')
            .map_or(0, |verb| invitation_bonus(prefix, verb)),
    }
}

fn public_link_bonus(prefix: &str, text: &str) -> i64 {
    let Some(left) = prefix.chars().last() else {
        return 0;
    };
    let Some(right) = text.chars().next() else {
        return 0;
    };
    let key = ((left as u64) << 32) | right as u64;
    // Sorted, bounded word-list-derived adjacent Han pairs. Not corpus counts.
    const PAIRS: &[u64] = include!(concat!(env!("OUT_DIR"), "/word-list-links.rs"));
    if PAIRS.binary_search(&key).is_ok() {
        24
    } else {
        0
    }
}

/// Reconcile an active candidate set with a saved order, without inventing choices.
pub fn ranking_indices(candidates: &[RankingCandidate], saved: &RankingOrder) -> Vec<usize> {
    let lookup: HashMap<_, _> = candidates.iter().enumerate().map(|(i, c)| (c, i)).collect();
    let mut seen = HashSet::new();
    let mut result = Vec::with_capacity(candidates.len());
    for candidate in &saved.candidates {
        if let Some(&index) = lookup.get(candidate) {
            if seen.insert(index) {
                result.push(index);
            }
        }
    }
    result.extend((0..candidates.len()).filter(|i| !seen.contains(i)));
    result
}

/// Call only after validation and a successful safe commit. Returns whether a
/// choice moved; the newest domain is retained even for a first-position choice.
pub fn promote_order(orders: &mut Vec<RankingOrder>, event: &PromotionEvent) -> bool {
    let mut order = if let Some(index) = orders.iter().position(|o| o.input == event.order.input) {
        let previous = orders.remove(index);
        let indices = ranking_indices(&event.order.candidates, &previous);
        RankingOrder {
            input: event.order.input.clone(),
            candidates: indices
                .into_iter()
                .map(|i| event.order.candidates[i].clone())
                .collect(),
        }
    } else {
        event.order.clone()
    };
    let mut moved = false;
    if let Some(index) = order.candidates.iter().position(|c| c == &event.selected) {
        if index > 0 {
            order.candidates.swap(index - 1, index);
            moved = true;
        }
    }
    if orders.len() >= 256 {
        orders.remove(0);
    }
    orders.push(order);
    moved
}

#[cfg(test)]
mod dialogue_tests {
    use super::*;

    #[test]
    fn temporal_activities_need_a_matching_person_or_action() {
        for (left, right) in [
            ("学生", "正在上课"),
            ("学生在", "上课"),
            ("正在", "上课"),
            ("同事", "明天去"),
            ("同事", "明天"),
            ("我今天", "请假"),
            ("情况", "尚可"),
            ("同时", "处理"),
        ] {
            assert!(phrase_rule(left, right), "{left} | {right}");
        }
        for (left, right) in [
            ("效果", "正在上课"),
            ("学校", "今天去"),
            ("同时", "明天去"),
            ("正在", "尚可"),
            ("同事", "明天甲板"),
            ("朋友", "在甲板"),
            ("同事", "明天。去"),
            ("成绩。", "尚可"),
        ] {
            assert!(!phrase_rule(left, right), "{left} | {right}");
        }
    }

    #[test]
    fn spelling_context_uses_the_actual_time_or_measure_boundary() {
        for (left, right, reading) in [
            ("你今天", "去学校", "qu'xue'xiao"),
            ("我想买", "一部新手机", "yi'bu'xin'shou'ji"),
            ("需要买", "一台电脑", "yi'tai'dian'nao"),
            ("请读", "一本书", "yi'ben'shu"),
        ] {
            assert!(
                spelling_link_bonus(left, right, reading) > 0,
                "{left} {right}"
            );
        }
        for (left, right, reading) in [
            ("市中心", "区图书馆", "qu'tu'shu'guan"),
            ("我想起", "一部新手机", "yi'bu'xin'shou'ji"),
            ("我想买", "一部新手机", "yi'bu'xin'shou'qi"),
            ("我想买", "一部新手机", "yi'pu'xin'shou'ji"),
            ("我想买", "一部小说", "yi'bu'xiao'shuo"),
        ] {
            assert_eq!(
                spelling_link_bonus(left, right, reading),
                0,
                "{left} {right}"
            );
        }
    }

    #[test]
    fn speculative_link_filter_only_skips_impossible_matches() {
        // Collisions must go through the same exact lookup as real matches.
        let collision = char::from_u32('天' as u32 + 256).unwrap().to_string();
        assert_eq!(
            EdgeRanking::slot(&collision, "会意"),
            EdgeRanking::slot("今天", "会议")
        );
        for capacity in [4, 32, 33, 1024, 8192, 20_000] {
            let mut snapshot = RankingSnapshot {
                sequence: 18,
                ..Default::default()
            };
            snapshot.links.reserve(capacity);
            for (left, right, count) in [
                ("今天", "会议", 2),
                ("明天", "会议", 8),
                ("𠮷", "会议", 5),
                ("今天", "回忆", 3),
            ] {
                snapshot
                    .links
                    .insert((left.into(), "hui'yi".into(), right.into()), (count, 14));
            }
            for n in 4..capacity.min(8192) {
                let left = char::from_u32(0x4e00 + n as u32).unwrap().to_string();
                snapshot
                    .links
                    .insert((left, "ci".into(), "词".into()), (1, 1));
            }
            let indexed = EdgeRanking::new(&snapshot, "今天");
            if capacity == 20_000 {
                assert!(indexed.links.is_none());
            }
            for prefix in [
                "",
                "今天",
                "刚好今天",
                "今天。",
                "明天",
                "昨天",
                "甲𠮷",
                "中，今天",
                "项目",
                &collision,
                "我明天",
                "贷款已",
            ] {
                for (reading, word) in [
                    ("hui'yi", "会议"),
                    ("hui'yi", "回忆"),
                    ("hui'yi", "会意"),
                    ("huiyi", "会议"),
                    ("qu", "去"),
                    ("yu'qi", "逾期"),
                    ("ci", "词"),
                ] {
                    assert_eq!(
                        indexed.link_bonus(prefix, reading, word),
                        snapshot.link_bonus(prefix, reading, word),
                        "{capacity}: {prefix} + {word}/{reading}"
                    );
                }
            }
            assert!(
                indexed.link_bonus("明天", "hui'yi", "会议")
                    > indexed.link_bonus("今天", "hui'yi", "会议")
            );
        }
    }

    #[test]
    fn borrowed_history_matches_owned_keys_and_small_suffix_scans() {
        let mut small = RankingSnapshot {
            sequence: 19,
            ..Default::default()
        };
        for (reading, word, count) in [
            ("hui'yi", "会议", 2),
            ("hui'yi", "回忆", 7),
            ("yi", "𠮷", 4),
        ] {
            small
                .words
                .insert((reading.to_owned(), word.to_owned()), (count, 8));
            assert_eq!(small.learned_count(reading, word), count);
            assert!(small.word_bonus(reading, word) > 0);
        }
        assert_eq!(small.learned_count("huiyi", "会议"), 0);
        assert_eq!(small.word_bonus("yi", "会议"), 0);
        for (left, count) in [("天", 1), ("今天", 3), ("𠮷今天", 7), ("在𠮷今天", 15)] {
            small
                .links
                .insert((left.into(), "hui'yi".into(), "会议".into()), (count, 18));
        }
        let mut large = small.clone();
        for i in 0..40 {
            large
                .links
                .insert((format!("无关{i}"), "hui'yi".into(), "会议".into()), (1, 9));
        }
        for prefix in [
            "",
            "天",
            "今天",
            "在𠮷今天",
            "就在𠮷今天",
            "今天。",
            "今天x",
            "今天，天",
        ] {
            for (reading, text) in [("hui'yi", "会议"), ("hui'yi", "回忆"), ("huiyi", "会议")]
            {
                assert_eq!(
                    small.link_bonus(prefix, reading, text),
                    large.link_bonus(prefix, reading, text),
                    "{prefix} {reading} {text}"
                );
            }
        }
        assert!(
            large.link_bonus("在𠮷今天", "hui'yi", "会议")
                > large.link_bonus("天", "hui'yi", "会议")
        );
    }

    #[test]
    fn recent_choice_is_bounded_decays_and_is_independent_per_reading() {
        let mut snapshot = RankingSnapshot {
            sequence: 10,
            ..RankingSnapshot::default()
        };
        let mut recent = Vec::new();
        for (pinyin, text, sequence) in [("shi", "是", 9), ("shi", "市", 10), ("si", "四", 10)] {
            snapshot
                .words
                .insert((pinyin.into(), text.into()), (1, sequence));
            recent.push(RecentWord {
                pinyin: pinyin.into(),
                text: text.into(),
                sequence,
            });
        }
        snapshot.index_recent_choices(&recent);
        assert_eq!(snapshot.word_bonus("shi", "市"), 32 + 320 + 256);
        assert_eq!(snapshot.word_bonus("shi", "是"), 32 + 320);
        assert_eq!(snapshot.word_bonus("si", "四"), 32 + 320 + 256);
        for age in [3, 4, 1023, 1024, 1280] {
            snapshot.sequence = 10 + age;
            assert_eq!(
                snapshot.word_bonus("shi", "市"),
                32 + recency(snapshot.sequence, 10, 320) + recency(snapshot.sequence, 10, 256)
            );
        }
        // Empty/legacy recent records never invent a last choice.
        snapshot.index_recent_choices(&[]);
        assert!(snapshot.recent_choices.is_empty());
    }

    #[test]
    fn recent_choice_uses_sequence_then_commit_order_and_transfers_preference() {
        let mut snapshot = RankingSnapshot::default();
        let recent = |text: &str, sequence| RecentWord {
            pinyin: "shi".into(),
            text: text.into(),
            sequence,
        };
        snapshot.index_recent_choices(&[recent("是", 4), recent("市", 4)]);
        assert_eq!(snapshot.recent_choices["shi"].0, "市");
        snapshot.index_recent_choices(&[recent("市", 4), recent("是", 5)]);
        assert_eq!(snapshot.recent_choices["shi"].0, "是");
        snapshot.index_recent_choices(&[recent("是", 5), recent("市", 4)]);
        assert_eq!(
            snapshot.recent_choices["shi"].0, "是",
            "sequence wins over storage order"
        );
        snapshot.index_recent_choices(&[recent("市", 0)]);
        assert!(snapshot.recent_choices.is_empty());
    }

    #[test]
    fn conversation_prior_is_sorted_bounded_and_only_uses_real_readings() {
        let lexicon = crate::engine::Lexicon::builtin().unwrap();
        for (pairs, expected_bonus) in [(DIALOGUE_PAIRS, 128), (COMMON_COLLOCATIONS, 512)] {
            assert!(pairs.windows(2).all(|pair| pair[0] < pair[1]));
            for &(pinyin, text) in pairs {
                assert!(
                    lexicon.contains_exact_pair(pinyin, text),
                    "{pinyin}: {text}"
                );
                assert_eq!(dialogue_bonus(pinyin, text), expected_bonus);
                assert_eq!(dialogue_bonus("invalid", text), 0);
            }
        }
        assert_eq!(
            dialogue_bonus("hui'yi", "回忆"),
            0,
            "feedback must not be an example-specific prior"
        );
    }
}
