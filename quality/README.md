# Flower user-scenario harness

This crate simulates how people actually use the input method: it types
Pinyin key by key, watches the candidate window, commits into a simulated host
document, lets the personal dictionary learn, restarts the session, and
measures how much effort the user needed.

The `office_sentences` suite covers ten longer full-spelling cases that
were excluded from historical office metrics as known issues. They retain
their original scenario IDs and keystrokes. Keeping them together preserves
the older `office_writing` comparison and requires all 16 sentence targets
to rank first. The reference run used 3.3034 keys per character.

## It is never part of the product build

- `quality/` is its own Cargo workspace (`[workspace]` in `quality/Cargo.toml`),
  so `cargo build`, `cargo test`, and `cargo clippy` at the repository root
  never compile it.
- It builds into `quality/target`, never into the product `target`.
- `scripts/package.py` and `scripts/installer.py` do not reference it, so no
  scenario file can reach a release ZIP or installer.
- `flower-sim guard` (and `quality/tests/isolation.rs`) fails the build if any
  of that stops being true.

## Running it

```powershell
# every suite, thresholds, and baseline regression gate
cargo run --manifest-path quality/Cargo.toml --bin flower-sim -- run

# one suite, one scenario, or one tag
cargo run --manifest-path quality/Cargo.toml --bin flower-sim -- run --suite daily_chat
cargo run --manifest-path quality/Cargo.toml --bin flower-sim -- run --id chat.greeting
cargo run --manifest-path quality/Cargo.toml --bin flower-sim -- run --tag top1

# reports
cargo run --manifest-path quality/Cargo.toml --bin flower-sim -- run --json report.json --md report.md

# random typing, keystroke latency, isolation guard, everything
cargo run --manifest-path quality/Cargo.toml --bin flower-sim -- fuzz --cases 300 --keys 150
cargo run --manifest-path quality/Cargo.toml --bin flower-sim -- perf --iterations 3
cargo run --manifest-path quality/Cargo.toml --bin flower-sim -- guard
cargo run --manifest-path quality/Cargo.toml --bin flower-sim -- all

# or through cargo test
cargo test --manifest-path quality/Cargo.toml
```

Simulated personal dictionaries live under `FLOWER_QUALITY_SCRATCH` (default:
the system temp directory). The harness never opens the real user dictionary.
The fuzz command counts each refused learning write once, including direct
candidate picks. A refusal fails the run even if typing was able to continue.
`FLOWER_QUALITY_PERF_BUDGET_MS` overrides the keystroke latency budget.

## Scenario files

`quality/corpora/*.jsonl` holds one JSON scenario per line. Blank lines and
lines starting with `#` or `//` are ignored. Unknown fields are rejected, so a
typo fails loudly instead of silently dropping an assertion.

```json
{
  "id": "chat.greeting.001",
  "suite": "daily_chat",
  "title": "A short greeting is the first candidate",
  "tags": ["top1", "short"],
  "known_issue": null,
  "profile": { "page_size": 7, "script": "simplified", "learning": true },
  "seed": { "learned": [{ "pinyin": "ni'hao", "text": "你好", "count": 3 }] },
  "steps": [
    { "op": "type", "text": "nihao" },
    { "op": "probe", "gold": "你好" },
    { "op": "expect", "top1": "你好", "composing": true },
    { "op": "key", "name": "space" },
    { "op": "expect", "doc": "你好", "composing": false }
  ]
}
```

### Profile

| field | default | meaning |
| --- | --- | --- |
| `page_size` | `7` | candidates per page |
| `script` | `simplified` | `simplified` or `traditional` |
| `lexicon` | `{"kind":"builtin"}` | or `{"kind":"tsv","data":"ni\t你\t100"}` for a hermetic dictionary |
| `learning` | `true` | personal learning |
| `adaptive_ranking` | `true` | adaptive ranking |
| `host_edit_succeeds` | `true` | `false` simulates a refused host edit, which must persist nothing |

### Seed

`entries` (`pinyin`/`text`/`weight`), `learned` (`pinyin`/`text`/`count`), and
`auto_phrases` (`pinyin`/`text`) describe a personal dictionary the user
already owns before the scenario starts.

### Known product limitations

Set `known_issue` to a short reason when a scenario documents a real product
limitation rather than the intended behaviour. Its assertions still run and
appear in the report under "Known product limitations", but they do not fail
the run and its probes stay out of the experience metrics.

### Steps

| op | fields | what it does |
| --- | --- | --- |
| `type` | `text` | plain character keys |
| `type_shift` | `text` | character keys with Shift held |
| `key` | `name`, `shift`, `control`, `alt` | one named key or single character |
| `pick` | `n` | select the n-th candidate across all pages |
| `pick_on_page` | `index` | select a zero-based candidate on the shown page |
| `page` | `direction` | `next` or `prev` |
| `raw` | | commit the original spelling |
| `commit` | | explicit session commit |
| `cancel` | | explicit cancel |
| `ai` | `corrected`, `reading`, `stale`, `expect_applied` | a scripted AI reply |
| `restart` | | rebuild the session from the persisted dictionary |
| `learning` | `enabled` | toggle learning and adaptive ranking |
| `mode` | `value` | `chinese` or `english`; English mode consumes no keys |
| `mark` | | restart keystroke accounting for the next probe |
| `host_text` | `text` | replace the simulated host document |
| `script` | `value` | switch script mid-session |
| `page_size` | `value` | resize the candidate window |
| `probe` | `gold`, `label`, `chars` | record UX metrics for one intended word |
| `expect` | see below | assert what the user sees |

Named keys: `space`, `enter`, `esc`, `backspace`, `delete`, `left`, `right`,
`up`, `down`, `pageup`, `pagedown`, or any single character.

### Expect fields

`doc`, `doc_ends_with`, `doc_contains`, `last_commit`, `last_handled`,
`cancelled`, `preedit`, `pending`, `composing`, `top1`, `candidates`,
`candidate_count`, `contains`, `contains_anywhere`, `gold` with `gold_rank`,
`gold_rank_max`, `gold_page`, `page`, `page_count`, `highlighted`,
`learning_events`, `no_learning`, `phrase_events`, `promotions`,
`has_ai_candidate`, `has_spelling_candidate`, `has_completion_candidate`,
`ai_input`, `learned_words`, `dictionary_rejected`, `rejected_keys`,
`last_error_contains`, `english`.

### Keys the input method refuses

The engine caps one composition at 128 bytes. Beyond that the platform
restores the previous state and hands the key to the application, so the
harness does the same: the key is not consumed, a printable character lands in
the simulated document, `rejected_keys` counts it, and `last_error_contains`
shows why. English mode behaves the same way for every key: characters,
space, Enter, and Backspace are applied to the simulated document, other keys
change nothing.

## Metrics, thresholds, and the regression gate

Every `probe` records where the intended word appeared:

- `top1_rate`: the intended word was the first candidate
- `first_page_rate`: the intended word was reachable without paging
- `mean_rank` and `p95_rank`: how far the user had to look
- `mean_keystrokes_per_char`: typing effort per intended character

`quality/thresholds.json` sets the minimum acceptable experience per suite.
`quality/baseline.json` records the accepted experience; a run that gets worse
than the baseline fails. Refresh it deliberately with
`flower-sim run --update-baseline` after an intentional improvement.

## Authoring rules

1. Write scenarios the way a person types: real phrases, real habits, real
   mistakes. No synthetic key soup outside the fuzz job.
2. Use `probe` for ranking quality. Assert an exact candidate list only when
   the behaviour is deterministic and the scenario uses a hermetic `tsv`
   lexicon.
3. Assert what the user sees (`doc`, `top1`, `contains`, `gold_rank_max`),
   not internal state, unless the point of the scenario is privacy or
   learning (`no_learning`, `learned_words`, `promotions`).
4. Never change product code from this crate. If a scenario exposes a product
   problem, keep the scenario, set `known_issue` with the reason, and report
   it instead of weakening the assertion.
