//! Fixed developer probe: enumerates single-character verbs against common
//! noun readings, so composition tables and gates can be audited without the
//! user's dictionary or any host text.
//!
//! Usage: composition_probe [verb+object text ...] prints the first page for
//! each raw input. Without arguments it audits every verb and noun combination.
//! Output columns are tab separated: composition, raw input, whether the
//! composition is offered at all, its rank, and the first candidate text.
use flower::engine::{Key, KeyEvent, Lexicon, PinyinSession};
use flower::user_dictionary::{LearnedEntry, UserDictionary};
use std::sync::Arc;

// Verb characters sharing the readings that the composition tables cover, plus
// ordinary verbs that are deliberately not curated.
const VERBS: &[(&str, &str)] = &[
    ("捡", "jian"),
    ("剪", "jian"),
    ("见", "jian"),
    ("建", "jian"),
    ("戴", "dai"),
    ("带", "dai"),
    ("去", "qu"),
    ("取", "qu"),
    ("穿", "chuan"),
    ("看", "kan"),
    ("听", "ting"),
    ("吃", "chi"),
    ("买", "mai"),
];

// High-frequency noun readings taken from the builtin dictionary. Every verb is
// combined with every noun, so the probe also lists combinations no table holds.
const NOUNS: &[(&str, &str)] = &[
    ("球", "qiu"),
    ("网球", "wang'qiu"),
    ("篮球", "lan'qiu"),
    ("足球", "zu'qiu"),
    ("乒乓球", "ping'pang'qiu"),
    ("羽毛球", "yu'mao'qiu"),
    ("排球", "pai'qiu"),
    ("皮球", "pi'qiu"),
    ("棒球", "bang'qiu"),
    ("球拍", "qiu'pai"),
    ("网球拍", "wang'qiu'pai"),
    ("网球场", "wang'qiu'chang"),
    ("篮球场", "lan'qiu'chang"),
    ("足球场", "zu'qiu'chang"),
    ("游泳池", "you'yong'chi"),
    ("电脑", "dian'nao"),
    ("电影", "dian'ying"),
    ("手机", "shou'ji"),
    ("钥匙", "yao'shi"),
    ("钱包", "qian'bao"),
    ("眼镜", "yan'jing"),
    ("帽子", "mao'zi"),
    ("手表", "shou'biao"),
    ("衣服", "yi'fu"),
    ("鞋子", "xie'zi"),
    ("袜子", "wa'zi"),
    ("外套", "wai'tao"),
    ("雨伞", "yu'san"),
    ("行李", "xing'li"),
    ("快递", "kuai'di"),
    ("外卖", "wai'mai"),
    ("包裹", "bao'guo"),
    ("公司", "gong'si"),
    ("学校", "xue'xiao"),
    ("图书馆", "tu'shu'guan"),
    ("市场", "shi'chang"),
    ("客户", "ke'hu"),
    ("朋友", "peng'you"),
    ("家长", "jia'zhang"),
    ("同事", "tong'shi"),
    ("网站", "wang'zhan"),
    ("房子", "fang'zi"),
    ("数据库", "shu'ju'ku"),
    ("表格", "biao'ge"),
    ("头发", "tou'fa"),
    ("指甲", "zhi'jia"),
    ("刘海", "liu'hai"),
    ("树枝", "shu'zhi"),
    ("视频", "shi'pin"),
    ("纸片", "zhi'pian"),
    ("垃圾", "la'ji"),
    ("硬币", "ying'bi"),
    ("耳机", "er'ji"),
    ("头盔", "tou'kui"),
    ("手套", "shou'tao"),
    ("玩具", "wan'ju"),
    ("口红", "kou'hong"),
    ("口罩", "kou'zhao"),
    ("瓶子", "ping'zi"),
    ("石头", "shi'tou"),
    ("东西", "dong'xi"),
    ("树叶", "shu'ye"),
    ("纸屑", "zhi'xie"),
    ("贝壳", "bei'ke"),
    ("西瓜", "xi'gua"),
    ("饭", "fan"),
    ("书", "shu"),
    ("水", "shui"),
];

fn session(raw: &str, prefix: &str, lexicon: &Lexicon, data: &UserDictionary) -> PinyinSession {
    let mut session = PinyinSession::from_lexicon(lexicon.clone(), 9).unwrap();
    session.set_ranking_snapshot(Arc::new(data.ranking_snapshot()));
    session.set_host_prefix(prefix);
    for c in raw.chars() {
        session.process_key(KeyEvent::plain(Key::Char(c))).unwrap();
    }
    session
}

// A fixed, saturated learning history: every audited verb character and noun
// was chosen many times. Frequency alone must not create a composition.
fn learned_history() -> UserDictionary {
    let mut data = UserDictionary {
        selection_sequence: 32,
        ..UserDictionary::default()
    };
    for &(verb, reading) in VERBS {
        data.learned.push(LearnedEntry {
            pinyin: reading.to_owned(),
            text: verb.to_owned(),
            count: 32,
        });
    }
    for &(noun, reading) in NOUNS {
        data.learned.push(LearnedEntry {
            pinyin: reading.to_owned(),
            text: noun.to_owned(),
            count: 32,
        });
    }
    data
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let lexicon = Lexicon::builtin().unwrap();
    let plain = UserDictionary::default();
    if !args.is_empty() {
        for raw in &args {
            let s = session(raw, "", &lexicon, &plain);
            let page: Vec<_> = s
                .candidates_on_current_page()
                .iter()
                .take(7)
                .map(|c| c.text.clone())
                .collect();
            println!("{raw}\t{}", page.join("|"));
        }
        return;
    }
    println!("# columns: composition\traw\tpresent\trank\tfirst");
    let learned = learned_history();
    audit(&lexicon, &plain, "plain");
    audit(&lexicon, &learned, "learned");
}

fn audit(lexicon: &Lexicon, data: &UserDictionary, label: &str) {
    let mut offered = 0;
    let mut missing = 0;
    println!("# history={label}");
    for &(verb, verb_reading) in VERBS {
        for &(noun, noun_reading) in NOUNS {
            let expected = format!("{verb}{noun}");
            let raw = format!("{verb_reading}{}", noun_reading.replace('\'', ""));
            let s = session(&raw, "", lexicon, data);
            let all = s.candidates();
            let rank = all.iter().position(|c| c.text == expected);
            let first = all.first().map_or(String::new(), |c| c.text.clone());
            if rank.is_some() {
                offered += 1;
            } else {
                missing += 1;
            }
            println!(
                "{label}\t{expected}\t{raw}\t{}\t{}\t{first}",
                u8::from(rank.is_some()),
                rank.map_or("-".to_owned(), |index| index.to_string()),
            );
        }
    }
    println!("# history={label} offered={offered} missing={missing}");
}
