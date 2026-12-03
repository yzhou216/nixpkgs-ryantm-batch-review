#!/usr/bin/env -S cargo +nightly -Zscript -q
---
[package]
edition = "2024"

[dependencies]
jiff = "0.2"
regex = "1"
serde = { version = "1", features = ["derive"] }
serde_json = "1"
---
// SPDX-FileCopyrightText: 2026 Yiyu Zhou <yiyu@yiyuzhou.io>
//
// SPDX-License-Identifier: 0BSD OR CC0-1.0

//! Batch review tool for open r-ryantm pull requests in Nixpkgs.
//!
//! Every GitHub call goes through the gh CLI, so the user's token and scopes
//! apply.  The commands open-prs, attrs, details, classify, heavy, summary,
//! status and notif-scan only read from GitHub.  dispatch pushes the fork's
//! batch-review branch and starts the dispatcher unless given --dry-run, and
//! notif-clear changes notifications only when given --apply.

use jiff::{SignedDuration, Timestamp};
use regex::Regex;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::error::Error;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::LazyLock;
use std::thread::sleep;
use std::time::Duration;
use std::{env, fs};

type Res<T> = Result<T, Box<dyn Error>>;

const USAGE: &str = "usage: nrgha.rs COMMAND [ARGS]

  open-prs OUT                     fetch every open nixpkgs PR
  attrs OPEN_PRS OUT               list attributes that r-ryantm bumps
  details OPEN_PRS OUT             fetch state and review results of r-ryantm PRs
  classify DIR                     write DIR/classified.json
  heavy STATE CLASSIFIED OUT       list PRs whose last review hit a limit at the same head
  summary DIR                      print the counts of the next round
  status [--since TIME]            report the current or last round
  dispatch [--dry-run] [EXTRA_N..] queue the next round and start the dispatcher
  notif-scan [--since TIME] [--out FILE]
                                   list unread notifications with a suggested action
  notif-clear SCAN [--keep KEY..] [--done KEY..] [--clear KEY..] [--apply]
                                   apply the triage";

const BOT: &str = "github-actions[bot]";
const ACTIVE: &[&str] = &["queued", "in_progress", "waiting", "pending", "requested"];
const MAINLINE: &[&str] = &["master", "staging", "staging-next", "staging-nixos"];
const SMALL: &[&str] = &["1", "1-10", "11-100"];
const HEAVY: &[&str] = &[
    "cancelled after",
    "exceeded the maximum execution time",
    "operation was canceled",
    "lost communication",
    "exit code 143",
];
const NOTIF_BOTS: &[&str] = &[
    "r-ryantm",
    "nixpkgs-ci",
    "github-actions",
    "nixos-discourse",
    "nixpkgs-merge-bot",
    "dependabot",
    "copilot-pull-request-reviewer",
    "ofborg",
];
// Result reports from nixpkgs-review-gha and from people running nixpkgs-review locally
const REVIEW_RESULTS: &[&str] = &["nixpkgs-review-gha", "## `nixpkgs-review` result"];
// Lines of the fork's dispatch.py that keep every review comment-only and Darwin sandboxed
const SAFETY: &[(&str, &str)] = &[
    ("approvals off", r"(?m)^APPROVE = False$"),
    ("r-ryantm comment only", r#"(?m)^COMMENT_ONLY_AUTHORS = \{"r-ryantm"\}$"#),
    ("x86_64-darwin off", r#"(?m)^\s*"x86_64-darwin": "no",$"#),
    ("aarch64-darwin sandboxed", r#"(?m)^\s*"aarch64-darwin": "yes_sandbox_true",$"#),
    ("batch results silent", r#"(?m)^\s*"post-result": "false",$"#),
];
// Steps of a review job that run before nixpkgs-review, as SETUP_STEPS in dispatch.py
const SETUP_STEPS: &[&str] = &["setup nu", "setup nix"];
// Lines of review/report.nu on the fork's main branch that keep a follow-up from
// posting failures the pull request already lists (maintainer request, 2026-11-30)
const REPORT_SAFETY: &[(&str, &str)] = &[
    ("known failures read", r"(?m)^let known = .*known-failures \$inputs\.pr"),
    ("follow-up posts only new failures", r"(?m)^\s*not \$follow_up or \(\$known != null and \(\$new_systems \| is-not-empty\)\)$"),
];

static BUMP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?P<attr>[A-Za-z0-9_.+-]+): (?P<old>\S+) (?:->|→) (?P<new>\S+)").unwrap());
static LOOSE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?P<attrs>[A-Za-z0-9_.+\-, /{}]+?):\s*(?P<rest>.*)$").unwrap());
static TARGET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:->|→|=>|\bto\b)\s*v?(?P<new>[0-9][^\s,;:()\[\]]*)").unwrap());
static BRACE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?P<pre>[^{]*)\{(?P<alts>[^}]*)\}(?P<post>.*)$").unwrap());
static PYTHON_SET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^python3\d*(?:packages|\.pkgs)\.").unwrap());
static COMMIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Commit:\s*\[?`([0-9a-f]{7,40})`").unwrap());
static ROUND: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^batch-review: queue the (.+) r-ryantm round$").unwrap());
static FAILED_ON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"failed on ([A-Za-z0-9_-]+)").unwrap());

fn main() -> ExitCode {
    let raw: Vec<String> = env::args().skip(1).collect();
    match run(&raw) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("nrgha: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(raw: &[String]) -> Res<()> {
    let (cmd, rest) = raw.split_first().ok_or(USAGE)?;
    let args = Args::parse(rest);
    match cmd.as_str() {
        "open-prs" => cmd_open_prs(args.pos(0)?),
        "attrs" => cmd_attrs(args.pos(0)?, args.pos(1)?),
        "details" => cmd_details(args.pos(0)?, args.pos(1)?),
        "classify" => cmd_classify(Path::new(args.pos(0)?)),
        "heavy" => cmd_heavy(args.pos(0)?, args.pos(1)?, args.pos(2)?),
        "summary" => cmd_summary(Path::new(args.pos(0)?)),
        "status" => cmd_status(&args),
        "dispatch" => cmd_dispatch(&args),
        "notif-scan" => cmd_notif_scan(&args),
        "notif-clear" => cmd_notif_clear(&args),
        _ => Err(USAGE.into()),
    }
}

// Arguments

const SWITCHES: &[&str] = &["--dry-run", "--apply"];
const SINGLE: &[&str] = &["--since", "--out"];

/// Command line arguments split into positionals, valued flags and switches.
/// A valued flag in SINGLE takes one value; others take every following
/// value up to the next flag.
#[derive(Default)]
struct Args {
    pos: Vec<String>,
    flags: BTreeMap<String, Vec<String>>,
    switches: BTreeSet<String>,
}

impl Args {
    fn parse(raw: &[String]) -> Self {
        let mut args = Args::default();
        let mut flag: Option<String> = None;
        for a in raw {
            if SWITCHES.contains(&a.as_str()) {
                args.switches.insert(a.clone());
                flag = None;
            } else if a.starts_with("--") {
                args.flags.entry(a.clone()).or_default();
                flag = Some(a.clone());
            } else if let Some(f) = flag.clone() {
                args.flags.entry(f.clone()).or_default().push(a.clone());
                flag = (!SINGLE.contains(&f.as_str())).then_some(f);
            } else {
                args.pos.push(a.clone());
            }
        }
        args
    }

    fn pos(&self, i: usize) -> Res<&str> {
        self.pos.get(i).map(String::as_str).ok_or_else(|| USAGE.into())
    }

    fn one(&self, flag: &str) -> Option<&str> {
        self.flags.get(flag).and_then(|v| v.first()).map(String::as_str)
    }

    fn many(&self, flag: &str) -> Vec<String> {
        self.flags.get(flag).cloned().unwrap_or_default()
    }

    fn has(&self, switch: &str) -> bool {
        self.switches.contains(switch)
    }
}

// GitHub

/// Runs gh with `args`, feeding `input` on stdin, and retries failures with
/// a growing delay.
fn gh_with(args: &[&str], input: Option<&str>, tries: u64) -> Res<String> {
    let mut last = String::new();
    for attempt in 0..tries {
        let mut child = Command::new("gh")
            .args(args)
            .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
            stdin.write_all(text.as_bytes())?;
        }
        let out = child.wait_with_output()?;
        if out.status.success() {
            return Ok(String::from_utf8(out.stdout)?);
        }
        last = clip(String::from_utf8_lossy(&out.stderr).trim(), 300);
        // Missing resources and invalid requests stay that way
        if last.contains("(HTTP 404)") || last.contains("(HTTP 422)") {
            break;
        }
        eprintln!("gh retry {attempt}: {}", clip(&last, 200));
        if attempt + 1 < tries {
            sleep(Duration::from_secs((10 * (attempt + 1)).min(60)));
        }
    }
    Err(format!("gh {}: {last}", clip(&args.join(" "), 120)).into())
}

fn gh(args: &[&str]) -> Res<String> {
    gh_with(args, None, 8)
}

fn gh_json(args: &[&str]) -> Res<Value> {
    Ok(serde_json::from_str(&gh(args)?)?)
}

/// Runs gh with a -q filter that prints one JSON value per line.
fn gh_lines(args: &[&str]) -> Res<Vec<Value>> {
    gh(args)?
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| Ok(serde_json::from_str(l)?))
        .collect()
}

fn graphql_with(query: &str, variables: Value, tries: u64) -> Res<Value> {
    let body = json!({ "query": query, "variables": variables }).to_string();
    let reply: Value = serde_json::from_str(&gh_with(&["api", "graphql", "--input", "-"], Some(&body), tries)?)?;
    match reply.get("data") {
        Some(data) if !data.is_null() => Ok(data.clone()),
        _ => Err(format!("graphql: {}", clip(&reply["errors"].to_string(), 300)).into()),
    }
}

fn graphql(query: &str) -> Res<Value> {
    graphql_with(query, json!({}), 8)
}

/// Queries `fields` for each number of `nums` in chunks of 25 aliased
/// pullRequest lookups and returns the found ones by number.
fn nixpkgs_prs(nums: &[u64], fields: &str) -> Res<BTreeMap<u64, Value>> {
    nums.chunks(25).try_fold(BTreeMap::new(), |acc, chunk| {
        let aliases = chunk
            .iter()
            .map(|n| format!("p{n}: pullRequest(number: {n}) {{ {fields} }}"))
            .collect::<Vec<_>>()
            .join(" ");
        let data = graphql(&format!(r#"{{ repository(owner: "NixOS", name: "nixpkgs") {{ {aliases} }} }}"#))?;
        let next: BTreeMap<u64, Value> = acc
            .into_iter()
            .chain(
                chunk
                    .iter()
                    .map(|n| (*n, data["repository"][format!("p{n}")].clone()))
                    .filter(|(_, pr)| pr.is_object()),
            )
            .collect();
        if nums.len() > 25 {
            eprintln!("{}", next.len());
        }
        Ok::<_, Box<dyn Error>>(next)
    })
}

// Values, files and time

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

fn login(v: &Value) -> Option<String> {
    v["author"]["login"].as_str().map(String::from)
}

fn nodes(v: &Value) -> impl Iterator<Item = &Value> {
    v["nodes"].as_array().into_iter().flatten()
}

fn clip(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

fn one_line(text: &str, n: usize) -> String {
    clip(&text.split_whitespace().collect::<Vec<_>>().join(" "), n)
}

/// Returns the nixpkgs-review-gha fork that runs the batch, from NRGHA_FORK.
fn fork() -> &'static str {
    static FORK: LazyLock<String> =
        LazyLock::new(|| env::var("NRGHA_FORK").unwrap_or_else(|_| "yzhou216/nixpkgs-review-gha".into()));
    &FORK
}

/// Returns the work directory, from NRGHA_WORK.
fn work() -> PathBuf {
    env::var("NRGHA_WORK").map_or_else(|_| PathBuf::from("/tmp/nrgha-batch"), PathBuf::from)
}

fn load<T: DeserializeOwned>(path: impl AsRef<Path>) -> Res<T> {
    let path = path.as_ref();
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(serde_json::from_str(&text)?)
}

/// Writes `text` to `path` through a temporary file, so readers never see a
/// partial file.
fn write_atomic(path: impl AsRef<Path>, text: &str) -> Res<()> {
    let path = path.as_ref();
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, text)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

fn save<T: Serialize>(path: impl AsRef<Path>, data: &T) -> Res<()> {
    write_atomic(path, &(serde_json::to_string(data)? + "\n"))
}

fn save_pretty<T: Serialize>(path: impl AsRef<Path>, data: &T) -> Res<()> {
    write_atomic(path, &(serde_json::to_string_pretty(data)? + "\n"))
}

/// Formats `value` the way Python's `json.dump(indent=1, sort_keys=True)`
/// does, which is how the dispatcher writes state.json.  Keys are already
/// sorted, since serde_json maps are ordered, and non-ASCII characters become
/// `\uXXXX` escapes, so a commit shows only the records that changed.
fn python_json(value: &Value) -> Res<String> {
    let mut buf = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, serde_json::ser::PrettyFormatter::with_indent(b" "));
    value.serialize(&mut ser)?;
    let text = String::from_utf8(buf)?;
    let escaped: String = text
        .chars()
        .map(|c| {
            if c.is_ascii() {
                c.to_string()
            } else {
                c.encode_utf16(&mut [0; 2]).iter().map(|u| format!("\\u{u:04x}")).collect()
            }
        })
        .collect();
    Ok(escaped + "\n")
}

fn ts(text: &str) -> Res<Timestamp> {
    Ok(text.parse::<Timestamp>().map_err(|e| format!("{text}: {e}"))?)
}

fn utc(t: Timestamp) -> String {
    t.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn minutes(d: SignedDuration) -> i64 {
    d.as_secs() / 60
}

// Collect

#[derive(Serialize, Deserialize, Clone)]
struct OpenPr {
    number: u64,
    title: String,
    author: Option<String>,
    draft: bool,
    base: String,
    #[serde(alias = "createdAt")]
    created_at: String,
    head: String,
    labels: Vec<String>,
}

impl OpenPr {
    fn by_ryantm(&self) -> bool {
        self.author.as_deref() == Some("r-ryantm")
    }
}

const OPEN_PRS_QUERY: &str = r#"query($after: String) {
  repository(owner: "NixOS", name: "nixpkgs") {
    pullRequests(states: OPEN, first: 100, after: $after, orderBy: {field: CREATED_AT, direction: DESC}) {
      pageInfo { hasNextPage endCursor }
      nodes { number title isDraft baseRefName createdAt headRefOid author { login } labels(first: 40) { nodes { name } } }
    }
  }
}"#;

fn open_pr(n: &Value) -> OpenPr {
    OpenPr {
        number: n["number"].as_u64().unwrap_or(0),
        title: s(&n["title"]).into(),
        author: login(n),
        draft: n["isDraft"] == true,
        base: s(&n["baseRefName"]).into(),
        created_at: s(&n["createdAt"]).into(),
        head: s(&n["headRefOid"]).into(),
        labels: nodes(&n["labels"]).map(|l| s(&l["name"]).to_string()).collect(),
    }
}

/// Fetches every open PR, not only r-ryantm's, since classify looks for other
/// PRs that supersede an r-ryantm bump.
fn cmd_open_prs(out: &str) -> Res<()> {
    let mut prs: Vec<OpenPr> = Vec::new();
    let mut after = Value::Null;
    loop {
        let data = graphql_with(OPEN_PRS_QUERY, json!({ "after": after }), 8)?;
        let conn = &data["repository"]["pullRequests"];
        prs.extend(nodes(conn).map(open_pr));
        eprintln!("{}", prs.len());
        if conn["pageInfo"]["hasNextPage"] != true {
            break;
        }
        after = conn["pageInfo"]["endCursor"].clone();
    }
    save(out, &prs)?;
    println!("open PRs {}, r-ryantm {}", prs.len(), prs.iter().filter(|p| p.by_ryantm()).count());
    Ok(())
}

fn cmd_attrs(open_prs: &str, out: &str) -> Res<()> {
    let prs: Vec<OpenPr> = load(open_prs)?;
    let attrs: BTreeSet<String> = prs
        .iter()
        .filter(|p| p.by_ryantm())
        .filter_map(|p| BUMP.captures(p.title.trim()).map(|c| c["attr"].to_string()))
        .collect();
    save(out, &attrs)?;
    println!("attrs {}", attrs.len());
    Ok(())
}

#[derive(Serialize, Deserialize, Clone)]
struct ReviewResult {
    author: Option<String>,
    commit: Option<String>,
    #[serde(alias = "createdAt")]
    created_at: String,
}

#[derive(Serialize, Deserialize, Clone)]
struct Detail {
    state: String,
    draft: bool,
    head: String,
    mergeable: String,
    results: Vec<ReviewResult>,
}

const DETAIL_FIELDS: &str =
    "state isDraft headRefOid mergeable comments(last: 60) { nodes { author { login } body createdAt } }";

/// Builds a PR's detail.  A result is any comment that mentions
/// nixpkgs-review-gha, whoever posted it; its reviewed commit comes from the
/// comment's "Commit:" line.
fn detail(pr: &Value) -> Detail {
    Detail {
        state: s(&pr["state"]).into(),
        draft: pr["isDraft"] == true,
        head: s(&pr["headRefOid"]).into(),
        mergeable: s(&pr["mergeable"]).into(),
        results: nodes(&pr["comments"])
            .filter(|c| s(&c["body"]).contains("nixpkgs-review-gha"))
            .map(|c| ReviewResult {
                author: login(c),
                commit: COMMIT.captures(s(&c["body"])).map(|m| m[1].to_string()),
                created_at: s(&c["createdAt"]).into(),
            })
            .collect(),
    }
}

fn cmd_details(open_prs: &str, out: &str) -> Res<()> {
    let prs: Vec<OpenPr> = load(open_prs)?;
    let nums: Vec<u64> = prs.iter().filter(|p| p.by_ryantm()).map(|p| p.number).collect();
    let details: BTreeMap<u64, Detail> =
        nixpkgs_prs(&nums, DETAIL_FIELDS)?.iter().map(|(n, pr)| (*n, detail(pr))).collect();
    save(out, &details)?;
    println!("details {}", details.len());
    Ok(())
}

// Classify

#[derive(Serialize, Deserialize, Clone, Default)]
struct Classified {
    number: u64,
    title: String,
    class: String,
    head: Option<String>,
    linux: Option<String>,
    darwin: Option<String>,
    attr: Option<String>,
    old: Option<String>,
    new: Option<String>,
    master: Option<String>,
    superseded_by: Vec<u64>,
    any_result: bool,
}

struct Target {
    number: u64,
    new: String,
    draft: bool,
    base: String,
}

/// Splits `version` into components like Nix's `builtins.compareVersions`:
/// runs of digits and runs of other characters, separated by dots and dashes.
fn components(version: &str) -> Vec<&str> {
    let b = version.as_bytes();
    let sep = |c: u8| c == b'.' || c == b'-';
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if sep(b[i]) {
            i += 1;
            continue;
        }
        let start = i;
        let digits = b[i].is_ascii_digit();
        while i < b.len() && !sep(b[i]) && b[i].is_ascii_digit() == digits {
            i += 1;
        }
        out.push(&version[start..i]);
    }
    out
}

fn is_num(c: &str) -> bool {
    !c.is_empty() && c.bytes().all(|b| b.is_ascii_digit())
}

/// Orders two components the way Nix does: numbers numerically, an empty
/// component before a number, "pre" before anything else, numbers after
/// words, and words lexically.
fn component_lt(c1: &str, c2: &str) -> bool {
    let num_cmp = |a: &str, b: &str| {
        let (a, b) = (a.trim_start_matches('0'), b.trim_start_matches('0'));
        a.len().cmp(&b.len()).then_with(|| a.cmp(b))
    };
    match (is_num(c1), is_num(c2)) {
        (true, true) => num_cmp(c1, c2) == Ordering::Less,
        _ if c1.is_empty() && is_num(c2) => true,
        _ if c1 == "pre" && c2 != "pre" => true,
        _ if c2 == "pre" => false,
        (_, true) => true,
        (true, _) => false,
        _ => c1 < c2,
    }
}

fn compare(v1: &str, v2: &str) -> Ordering {
    let (a, b) = (components(v1), components(v2));
    (0..a.len().max(b.len()))
        .map(|i| (a.get(i).copied().unwrap_or(""), b.get(i).copied().unwrap_or("")))
        .find_map(|(c1, c2)| {
            if component_lt(c1, c2) {
                Some(Ordering::Less)
            } else if component_lt(c2, c1) {
                Some(Ordering::Greater)
            } else {
                None
            }
        })
        .unwrap_or(Ordering::Equal)
}

fn norm(attr: &str) -> String {
    let lower = attr.trim().to_lowercase();
    let bare = lower.strip_prefix("pkgs.").unwrap_or(&lower);
    PYTHON_SET.replace(bare, "python3packages.").into_owned()
}

/// Splits a title's attribute list at commas, slashes and whitespace outside
/// braces.
fn split_outside_braces(spec: &str) -> Vec<String> {
    let (parts, last, _) = spec.chars().fold((Vec::new(), String::new(), 0), |(mut parts, mut cur, depth), c| {
        let depth = match c {
            '{' => depth + 1,
            '}' => depth - 1,
            _ => depth,
        };
        if depth == 0 && (c == ',' || c == '/' || c.is_whitespace()) {
            if !cur.is_empty() {
                parts.push(cur);
            }
            (parts, String::new(), depth)
        } else {
            cur.push(c);
            (parts, cur, depth)
        }
    });
    parts.into_iter().chain((!last.is_empty()).then_some(last)).collect()
}

/// Expands a title's attribute list, including brace forms such as
/// python3Packages.{a,b}.
fn expand(spec: &str) -> Vec<String> {
    split_outside_braces(spec)
        .into_iter()
        .flat_map(|part| match BRACE.captures(&part) {
            Some(b) => b["alts"].split(',').map(|alt| format!("{}{alt}{}", &b["pre"], &b["post"])).collect(),
            None => vec![part.clone()],
        })
        .collect()
}

/// Parses any PR title leniently, such as "attr[, attr2]: ... -> 1.2" or
/// "attr: update to 1.2", into normalized attributes and the target version.
fn parse_other(title: &str) -> Vec<(String, String)> {
    LOOSE
        .captures(title.trim())
        .and_then(|m| TARGET.captures(&m["rest"]).map(|t| (m["attrs"].to_string(), t["new"].to_string())))
        .map(|(attrs, new)| {
            let new = new.trim_end_matches('.').to_string();
            expand(&attrs).iter().map(|a| (norm(a), new.clone())).collect()
        })
        .unwrap_or_default()
}

fn bump_index(prs: &[OpenPr]) -> HashMap<String, Vec<Target>> {
    prs.iter()
        .flat_map(|p| {
            parse_other(&p.title).into_iter().map(move |(attr, new)| {
                (attr, Target { number: p.number, new, draft: p.draft, base: p.base.clone() })
            })
        })
        .fold(HashMap::new(), |mut index, (attr, target)| {
            index.entry(attr).or_insert_with(Vec::new).push(target);
            index
        })
}

/// Returns the range value of a CI rebuild label family, such as 1-10 for
/// `10.rebuild-linux: 1-10`, since CI adds both `1` and `1-10`.
fn bucket(labels: &[String], prefix: &str) -> Option<String> {
    let vals: BTreeSet<&str> =
        labels.iter().filter_map(|l| l.strip_prefix(prefix).and_then(|r| r.strip_prefix(": "))).collect();
    vals.iter()
        .find(|v| v.contains('-'))
        .or_else(|| vals.iter().find(|v| v.contains('+')))
        .or_else(|| vals.iter().next())
        .map(|v| v.to_string())
}

/// Classifies one r-ryantm PR.  Only the class "review" can be queued: an
/// open, non-draft PR against master whose title parses as a bump, that no
/// other open PR supersedes, whose target master has not reached, whose
/// attribute exists on master, with at most 100 rebuilds, without a merge
/// conflict and without a result for its current head.
fn classify(
    p: &OpenPr,
    d: Option<&Detail>,
    master_versions: &HashMap<String, Value>,
    index: &HashMap<String, Vec<Target>>,
    fork_reviewed: &HashMap<u64, String>,
) -> Classified {
    let base = Classified {
        number: p.number,
        title: p.title.clone(),
        linux: bucket(&p.labels, "10.rebuild-linux"),
        darwin: bucket(&p.labels, "10.rebuild-darwin"),
        ..Default::default()
    };
    let with_class = |c: &Classified, class: &str| Classified { class: class.into(), ..c.clone() };
    let Some(d) = d else {
        return with_class(&base, "no details");
    };
    let base = Classified { head: Some(d.head.clone()), any_result: !d.results.is_empty(), ..base };
    if d.state != "OPEN" {
        return with_class(&base, "not open");
    }
    let Some(m) = BUMP.captures(p.title.trim()) else {
        return with_class(&base, "unparsable title");
    };
    let (attr, old, new) = (&m["attr"], &m["old"], &m["new"]);
    let master = master_versions
        .get(attr)
        .filter(|v| v["found"] == true)
        .and_then(|v| v["version"].as_str())
        .map(String::from);
    let superseded_by: Vec<u64> = index
        .get(&norm(attr))
        .into_iter()
        .flatten()
        .filter(|o| o.number != p.number && compare(&o.new, new) != Ordering::Less)
        .filter(|o| !o.draft && MAINLINE.contains(&o.base.as_str()))
        .map(|o| o.number)
        .collect();
    let upgrade = compare(new, old) == Ordering::Greater;
    // Master moved since the PR opened and reached its target, and the PR is an upgrade
    let master_ahead = master.as_deref().is_some_and(|v| v != old && upgrade && compare(v, new) != Ordering::Less);
    let has_result_for_head =
        d.results.iter().any(|r| r.commit.as_deref().is_some_and(|c| d.head.starts_with(c)));
    // A batch review posts nothing, so its dispatched record is what marks the head as reviewed
    let reviewed_by_fork = fork_reviewed.get(&p.number).is_some_and(|head| *head == d.head);
    let within = |b: &Option<String>, set: &[&str]| b.as_deref().is_some_and(|v| set.contains(&v));
    let zero = |b: &Option<String>| b.as_deref() == Some("0");
    let small = within(&base.linux, SMALL) && (within(&base.darwin, SMALL) || zero(&base.darwin))
        || zero(&base.linux) && within(&base.darwin, SMALL);
    let class = if !superseded_by.is_empty() {
        "superseded by open PR".to_string()
    } else if master_ahead {
        "master already at or past".into()
    } else if master.is_none() {
        "attribute not on master".into()
    } else if d.draft {
        "draft".into()
    } else if p.base != "master" {
        format!("base {}", p.base)
    } else if !small {
        match &base.linux {
            Some(l) => format!("rebuilds linux {l} darwin {}", base.darwin.as_deref().unwrap_or("none")),
            None => "no CI labels".into(),
        }
    } else if d.mergeable == "CONFLICTING" {
        "merge conflict".into()
    } else if has_result_for_head {
        "has result for head".into()
    } else if reviewed_by_fork {
        "reviewed by fork".into()
    } else {
        "review".into()
    };
    Classified {
        class,
        attr: Some(attr.into()),
        old: Some(old.into()),
        new: Some(new.into()),
        master,
        superseded_by,
        ..base
    }
}

fn cmd_classify(dir: &Path) -> Res<()> {
    let prs: Vec<OpenPr> = load(dir.join("open_prs.json"))?;
    let details: BTreeMap<u64, Detail> = load(dir.join("details.json"))?;
    let master_versions: HashMap<String, Value> = load(dir.join("versions_x86_64-linux.json"))?;
    let index = bump_index(&prs);
    // Heads that a review from the fork already built, so that silent reviews are not repeated.
    // A run on which the dispatcher gave up for an infrastructure reason never built the
    // head, so it is queued again.
    let state: Value = load(work().join("fork/state.json")).unwrap_or(Value::Null);
    let built = |r: &Value| {
        r["final"].as_str().is_none_or(|f| !["setup,", "no runner,", "prepare,"].iter().any(|k| f.starts_with(k)))
    };
    let reviewed: HashMap<u64, String> = state["records"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, r)| !r["run_id"].is_null() && built(r))
        .filter_map(|(n, r)| Some((n.parse().ok()?, r["head"].as_str()?.to_string())))
        .collect();
    let out: Vec<Classified> = prs
        .iter()
        .filter(|p| p.by_ryantm())
        .map(|p| classify(p, details.get(&p.number), &master_versions, &index, &reviewed))
        .collect();
    save(dir.join("classified.json"), &out)?;
    let counts = out.iter().fold(BTreeMap::<String, usize>::new(), |mut counts, r| {
        let key = if r.class.starts_with("rebuilds") { "over 100 rebuilds".to_string() } else { r.class.clone() };
        *counts.entry(key).or_default() += 1;
        counts
    });
    let sorted: Vec<(String, usize)> = {
        let mut v: Vec<_> = counts.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        v
    };
    sorted.iter().for_each(|(class, n)| println!("{n:5} {class}"));
    Ok(())
}

// Heavy and queue

/// Returns the reviewable PRs whose earlier batch review hit a time or runner
/// limit at the PR's current head, and how many hit a limit at all.  Such a
/// review would most likely fail the same way again.  Records that store the
/// reviewed head are compared directly; for older ones, the head counts as
/// unchanged when its commit is older than the dispatch.
fn heavy_same(records: &Value, reviewable: &BTreeMap<u64, &Classified>) -> Res<(BTreeSet<u64>, usize)> {
    let rec = |n: u64| &records[n.to_string()];
    let stored_head = |n: u64| rec(n)["head"].as_str().filter(|h| !h.is_empty());
    let nums: Vec<u64> = reviewable
        .keys()
        .copied()
        .filter(|n| rec(*n)["status"] == "dispatched" && HEAVY.iter().any(|h| s(&rec(*n)["final"]).contains(h)))
        .collect();
    let undated: Vec<u64> = nums.iter().copied().filter(|n| stored_head(*n).is_none()).collect();
    let dates: BTreeMap<u64, Value> = if undated.is_empty() {
        BTreeMap::new()
    } else {
        nixpkgs_prs(&undated, "commits(last: 1) { nodes { commit { committedDate } } }")?
    };
    let committed_before_dispatch = |n: u64| {
        let committed = dates.get(&n).and_then(|pr| nodes(&pr["commits"]).next()).map(|c| s(&c["commit"]["committedDate"]));
        committed.and_then(|c| ts(c).ok()).zip(ts(s(&rec(n)["time"])).ok()).is_some_and(|(c, t)| c < t)
    };
    let same = nums
        .iter()
        .copied()
        .filter(|n| match stored_head(*n) {
            Some(h) => reviewable[n].head.as_deref() == Some(h),
            None => committed_before_dispatch(*n),
        })
        .collect();
    Ok((same, nums.len()))
}

fn reviewable(classified: &[Classified]) -> BTreeMap<u64, &Classified> {
    classified.iter().filter(|r| r.class == "review").map(|r| (r.number, r)).collect()
}

fn cmd_heavy(state: &str, classified: &str, out: &str) -> Res<()> {
    let state: Value = load(state)?;
    let classified: Vec<Classified> = load(classified)?;
    let (same, total) = heavy_same(&state["records"], &reviewable(&classified))?;
    save(out, &same)?;
    println!("{} heavy at the same head of {total}", same.len());
    Ok(())
}

/// Picks the PRs of a round: reviewable ones without any nixpkgs-review-gha
/// comment that are not heavy, plus `extra` numbers.
fn pick<'a>(classified: &'a [Classified], heavy: &BTreeSet<u64>, extra: &BTreeSet<u64>) -> Vec<&'a Classified> {
    classified
        .iter()
        .filter(|r| (r.class == "review" || extra.contains(&r.number)) && !r.any_result && !heavy.contains(&r.number))
        .collect()
}

/// Returns `state` with requeue records for `picked`, and counts of what they
/// replaced.  The dispatcher takes requeue records first, newest first.
fn queue(state: &Value, picked: &[&Classified]) -> (Value, BTreeMap<String, usize>) {
    let records = state["records"].as_object().cloned().unwrap_or_default();
    let (records, counts) = picked.iter().fold((records, BTreeMap::new()), |(mut records, mut counts), r| {
        let key = r.number.to_string();
        let old = records.get(&key).cloned().unwrap_or(Value::Null);
        let previous = [&old["run_id"], &old["previous_run_id"]].into_iter().find(|v| !v.is_null()).cloned();
        let label = match old["status"].as_str() {
            Some(status) => format!("replaced {status}"),
            None => "new".into(),
        };
        let record: Map<String, Value> = [
            ("status".to_string(), json!("requeue")),
            ("title".to_string(), json!(r.title)),
            ("head".to_string(), json!(r.head)),
        ]
        .into_iter()
        .chain(previous.map(|p| ("previous_run_id".to_string(), p)))
        .collect();
        records.insert(key, Value::Object(record));
        *counts.entry(label).or_default() += 1;
        (records, counts)
    });
    let mut new_state = state.as_object().cloned().unwrap_or_default();
    new_state.insert("records".into(), Value::Object(records));
    (Value::Object(new_state), counts)
}

fn cmd_summary(dir: &Path) -> Res<()> {
    let classified: Vec<Classified> = load(dir.join("classified.json"))?;
    let heavy: BTreeSet<u64> = load(dir.join("heavy_same.json"))?;
    let review = reviewable(&classified);
    let no_result: Vec<&&Classified> = review.values().filter(|r| !r.any_result).collect();
    let picked = pick(&classified, &heavy, &BTreeSet::new());
    println!(
        "r-ryantm open {}, reviewable {}, no result at all {}, heavy {}, to queue {}, Linux-only by label {}",
        classified.len(),
        review.len(),
        no_result.len(),
        no_result.iter().filter(|r| heavy.contains(&r.number)).count(),
        picked.len(),
        picked.iter().filter(|r| r.darwin.as_deref() == Some("0")).count()
    );
    Ok(())
}

// Status

fn dispatcher_runs() -> Res<Vec<Value>> {
    let fork = fork();
    gh_lines(&[
        "api",
        &format!("repos/{fork}/actions/workflows/batch-review.yml/runs?per_page=5"),
        "-q",
        ".workflow_runs[] | {id, status, conclusion, created_at, event}",
    ])
}

/// Returns the dispatcher runs still active.  Two jobless runs from October
/// stay queued forever, so only runs from the last 8 hours count.
fn live(runs: &[Value], now: Timestamp) -> Vec<&Value> {
    runs.iter()
        .filter(|r| ACTIVE.contains(&s(&r["status"])))
        .filter(|r| ts(s(&r["created_at"])).is_ok_and(|t| now.duration_since(t) < SignedDuration::from_hours(8)))
        .collect()
}

fn unread_count() -> Res<u64> {
    Ok(gh(&["api", "notifications?all=false&per_page=100", "--paginate", "-q", "length"])?
        .split_whitespace()
        .filter_map(|n| n.parse::<u64>().ok())
        .sum())
}

struct PrState {
    state: String,
    committed: String,
    has_result: bool,
}

fn pr_state(n: u64) -> Res<PrState> {
    let prs = nixpkgs_prs(
        &[n],
        "state headRefOid commits(last: 1) { nodes { commit { committedDate } } } comments(last: 40) { nodes { body } }",
    )?;
    let pr = prs.get(&n).ok_or_else(|| format!("PR {n} not found"))?;
    let head = s(&pr["headRefOid"]);
    Ok(PrState {
        state: s(&pr["state"]).into(),
        committed: nodes(&pr["commits"]).next().map(|c| s(&c["commit"]["committedDate"]).to_string()).unwrap_or_default(),
        has_result: nodes(&pr["comments"]).any(|c| {
            let body = s(&c["body"]);
            body.contains("nixpkgs-review-gha") && head.len() >= 7 && body.contains(&head[..7])
        }),
    })
}

/// Explains a failed batch review from its job annotations and suggests what
/// to do.  Batch reviews stay silent, so a failed system is named in an
/// annotation and a follow-up run reports it, while an infrastructure failure
/// is retried by the dispatcher.  The only manual action ever suggested is a
/// re-run of failed jobs of an older run that still posted its result.
fn diagnose(run: &Value) -> Res<(String, String, String)> {
    let fork = fork();
    let id = run["id"].to_string();
    let jobs = gh_lines(&[
        "api",
        &format!("repos/{fork}/actions/runs/{id}/jobs?filter=latest"),
        "-q",
        ".jobs[] | {id, name, conclusion, started_at, completed_at, failed_steps: [.steps[]? | select(.conclusion == \"failure\") | .name]}",
    ])?;
    let failed: Vec<&Value> = jobs.iter().filter(|j| j["conclusion"] == "failure").collect();
    let longest = failed
        .iter()
        .filter_map(|j| Some(ts(j["completed_at"].as_str()?).ok()?.duration_since(ts(s(&j["started_at"])).ok()?)))
        .max()
        .unwrap_or(SignedDuration::ZERO);
    let notes = failed
        .iter()
        .map(|j| gh_json(&["api", &format!("repos/{fork}/check-runs/{}/annotations", j["id"])]))
        .collect::<Res<Vec<Value>>>()?
        .iter()
        .flat_map(|a| a.as_array().cloned().unwrap_or_default())
        .map(|a| clip(s(&a["message"]).lines().next().unwrap_or(""), 120))
        .collect::<Vec<_>>()
        .join(" | ");
    let summary = jobs.iter().map(|j| format!("{}={}", s(&j["name"]), s(&j["conclusion"]))).collect::<Vec<_>>().join(", ");
    let title = s(&run["title"]);
    let Some(n) = title.strip_prefix("review #").and_then(|n| n.parse::<u64>().ok()) else {
        return Ok((summary, notes, "malformed PR input, not a batch record: ignore".into()));
    };
    let pr = pr_state(n)?;
    let only_report = failed.iter().all(|j| j["name"] == "report") && !failed.is_empty();
    let has = |k: &str| notes.contains(k);
    // Review jobs that died while setting up Nix or Nushell never ran nixpkgs-review
    let setup_only = !failed.is_empty()
        && failed.iter().all(|j| {
            let steps: Vec<&str> = j["failed_steps"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            s(&j["name"]).starts_with("review") && !steps.is_empty() && steps.iter().all(|st| SETUP_STEPS.contains(st))
        });
    let systems: Vec<String> = FAILED_ON.captures_iter(&notes).map(|c| c[1].to_string()).collect();
    let action = if !systems.is_empty() {
        format!(
            "new build failure on {}: the dispatcher reviews it alone and posts only if a failure the PR does not list yet comes back",
            systems.join(", ")
        )
    } else if has("known failures on") {
        "every failed package is already listed as failing on the PR (r-ryantm's report or an earlier result): nothing to do".into()
    } else if has("could not read the pull request") {
        "the report could not read the PR, so it posted nothing: leave".into()
    } else if pr.has_result {
        "result for the current head exists: nothing to do".to_string()
    } else if pr.state != "OPEN" {
        format!("PR {}: nothing to do", pr.state.to_lowercase())
    } else if setup_only {
        "setup of Nix or Nushell failed before nixpkgs-review (rmz download, for example): the dispatcher re-runs it, and once it gives up the next round queues it again".into()
    } else if has("was not acquired by Runner") {
        "no macOS runner: the dispatcher retries it with backoff".into()
    } else if has("exceeded the maximum execution time") || has("exit code 143") {
        "time or memory limit: leave, heavy skips it at this head".into()
    } else if has("lost communication") || has("shutdown signal") {
        if run["attempt"].as_u64().unwrap_or(1) > 1 {
            "runner lost again after a re-run: leave, heavy skips it at this head".into()
        } else if pr.committed.as_str() >= s(&run["created_at"]) {
            "runner lost, but the head changed since: leave for the next round".into()
        } else if !has("shutdown signal") && longest > SignedDuration::from_mins(60) {
            format!(
                "runner lost after {} min of building, most likely out of disk or memory: leave, heavy skips it at this head",
                minutes(longest)
            )
        } else {
            "runner lost at unchanged head: leave, the dispatcher retries it".into()
        }
    } else if only_report {
        "only the report failed: a result comment is wanted, otherwise leave it".into()
    } else {
        "job failed without an infrastructure cause (build broke the job, or nixpkgs-review timed out): leave".into()
    };
    Ok((summary, notes, action))
}

fn cmd_status(args: &Args) -> Res<()> {
    let fork = fork();
    let now = Timestamp::now();
    let commits = gh_json(&["api", &format!("repos/{fork}/commits?sha=batch-review&per_page=100")])?;
    let start = commits
        .as_array()
        .into_iter()
        .flatten()
        .find(|c| s(&c["commit"]["message"]).starts_with("batch-review: queue the"))
        .ok_or("no queue commit on the batch-review branch")?;
    let subject = s(&start["commit"]["message"]).lines().next().unwrap_or("");
    let since = match args.one("--since") {
        Some(t) => t.to_string(),
        None => utc(ts(s(&start["commit"]["committer"]["date"]))?),
    };
    let state = s(&gh_json(&["api", &format!("repos/{fork}/actions/workflows/batch-review.yml")])?["state"]).to_string();
    let runs = dispatcher_runs()?;
    let active = live(&runs, now);
    println!("now {}, round start {since} ({subject}, {})", utc(now), clip(s(&start["sha"]), 7));
    println!(
        "batch-review workflow {state}; dispatcher live: {}",
        if active.is_empty() { "no" } else { "yes, do not push state" }
    );
    runs.iter().take(3).for_each(|r| {
        println!("  dispatcher {} {} {} {} {}", r["id"], s(&r["status"]), s(&r["conclusion"]), s(&r["created_at"]), s(&r["event"]))
    });
    if state == "disabled_manually" && active.is_empty() {
        println!("round finished: the dispatcher disabled itself");
    }

    let reviews = gh_lines(&[
        "api",
        "--paginate",
        &format!("repos/{fork}/actions/workflows/review.yml/runs?created=>={since}&per_page=100"),
        "-q",
        ".workflow_runs[] | {id, title: .display_title, status, conclusion, created_at, attempt: .run_attempt, actor: .actor.login}",
    ])?;
    let (batch, manual): (Vec<&Value>, Vec<&Value>) = reviews.iter().partition(|r| r["actor"] == BOT);
    let tally = batch.iter().fold(BTreeMap::<String, usize>::new(), |mut t, r| {
        let key = r["conclusion"].as_str().unwrap_or(s(&r["status"])).to_string();
        *t.entry(key).or_default() += 1;
        t
    });
    println!("batch reviews {}: {tally:?}", batch.len());
    batch.iter().filter(|r| ACTIVE.contains(&s(&r["status"]))).for_each(|r| {
        let age = ts(s(&r["created_at"])).map(|t| minutes(now.duration_since(t))).unwrap_or(0);
        println!("  running {} {} for {}h{:02}m", r["id"], s(&r["title"]), age / 60, age % 60)
    });
    manual.iter().for_each(|r| {
        println!(
            "  manual (not batch) {} {} {} by {}",
            r["id"],
            s(&r["title"]),
            r["conclusion"].as_str().unwrap_or(s(&r["status"])),
            s(&r["actor"])
        )
    });
    for r in batch.iter().filter(|r| r["conclusion"] == "failure") {
        let (summary, notes, action) = diagnose(r)?;
        println!("  failed {} {} attempt {}: {summary}", r["id"], s(&r["title"]), r["attempt"]);
        if !notes.is_empty() {
            println!("    annotations: {}", clip(&notes, 400));
        }
        println!("    -> {action}");
    }
    println!("unread notifications {}", unread_count()?);
    Ok(())
}

// Dispatch

const ORDINALS: [&str; 20] = [
    "", "first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "ninth", "tenth", "eleventh",
    "twelfth", "thirteenth", "fourteenth", "fifteenth", "sixteenth", "seventeenth", "eighteenth", "nineteenth",
];
const ONES: [&str; 10] = ["", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine"];
const TENS: [&str; 10] = ["", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];

fn ordinal(n: usize) -> String {
    match n {
        100.. => {
            let head = format!("{} hundred", ONES[n / 100 % 10]);
            if n % 100 == 0 { format!("{head}th") } else { format!("{head} {}", ordinal(n % 100)) }
        }
        0..20 => ORDINALS[n].into(),
        _ if n % 10 == 0 => format!("{}ieth", TENS[n / 10].trim_end_matches('y')),
        _ => format!("{}-{}", TENS[n / 10], ORDINALS[n % 10]),
    }
}

fn git(dir: &Path, args: &[&str]) -> Res<String> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output()?;
    if out.status.success() {
        Ok(String::from_utf8(out.stdout)?)
    } else {
        Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()).into())
    }
}

fn next_round(fork: &Path) -> Res<String> {
    let log = git(fork, &["log", "--format=%s", "origin/batch-review"])?;
    let names: HashMap<String, usize> = (1..1000).map(|i| (ordinal(i), i)).collect();
    let last = ROUND.captures(&log).and_then(|c| names.get(&c[1]).copied()).unwrap_or(0);
    Ok(ordinal(last + 1))
}

/// Queues the next round.  Refuses while a dispatcher run is live, when the
/// fork's dispatch.py no longer keeps reviews comment-only and Darwin
/// sandboxed, or when classified.json is stale.  Then resets the fork clone,
/// recomputes the heavy list against the fetched state, writes requeue
/// records, commits, pushes, enables the workflow and dispatches it.
fn cmd_dispatch(args: &Args) -> Res<()> {
    let fork = fork();
    let dry = args.has("--dry-run");
    let extra: BTreeSet<u64> = args.pos.iter().map(|n| n.parse()).collect::<Result<_, _>>()?;
    let dir = work();
    let fork_dir = dir.join("fork");
    let now = Timestamp::now();
    if let Some(r) = live(&dispatcher_runs()?, now).first() {
        return Err(format!("refusing: dispatcher run {} is {}; it commits state.json itself", r["id"], s(&r["status"])).into());
    }
    git(&fork_dir, &["fetch", "-q", "origin", "batch-review"])?;
    git(&fork_dir, &["reset", "-q", "--hard", "origin/batch-review"])?;
    let source = fs::read_to_string(fork_dir.join("dispatch.py"))?;
    let broken: Vec<&str> = SAFETY
        .iter()
        .filter(|(_, pattern)| !Regex::new(pattern).is_ok_and(|re| re.is_match(&source)))
        .map(|(name, _)| *name)
        .collect();
    if !broken.is_empty() {
        return Err(format!("refusing: dispatch.py changed ({}); ask the user before queueing", broken.join(", ")).into());
    }
    let report = gh(&["api", "-H", "Accept: application/vnd.github.raw", &format!("repos/{fork}/contents/review/report.nu?ref=main")])?;
    let broken: Vec<&str> = REPORT_SAFETY
        .iter()
        .filter(|(_, pattern)| !Regex::new(pattern).is_ok_and(|re| re.is_match(&report)))
        .map(|(name, _)| *name)
        .collect();
    if !broken.is_empty() {
        return Err(format!("refusing: review/report.nu on main changed ({}); ask the user before queueing", broken.join(", ")).into());
    }
    let classified_path = dir.join("classified.json");
    if fs::metadata(&classified_path)?.modified()?.elapsed()? > Duration::from_secs(3 * 3600) {
        return Err("refusing: classified.json is over 3 hours old; run pipeline.sh first".into());
    }

    let state_path = fork_dir.join("state.json");
    let state: Value = load(&state_path)?;
    let classified: Vec<Classified> = load(&classified_path)?;
    let (heavy, _) = heavy_same(&state["records"], &reviewable(&classified))?;
    let picked = pick(&classified, &heavy, &extra);
    let (new_state, counts) = queue(&state, &picked);
    let message = format!("batch-review: queue the {} r-ryantm round", next_round(&fork_dir)?);
    let requeued = new_state["records"].as_object().map_or(0, |r| r.values().filter(|v| v["status"] == "requeue").count());
    println!(
        "{counts:?} queued {} Linux-only {} total requeue {requeued}",
        picked.len(),
        picked.iter().filter(|r| r.darwin.as_deref() == Some("0")).count()
    );
    println!("commit: {message}");
    if dry {
        println!("dry run: nothing written");
        return Ok(());
    }
    if picked.is_empty() {
        return Err("refusing: nothing to queue".into());
    }

    write_atomic(&state_path, &python_json(&new_state)?)?;
    git(&fork_dir, &["add", "state.json"])?;
    git(&fork_dir, &["commit", "-q", "-m", &message])?;
    git(&fork_dir, &["push", "-q", "origin", "HEAD:batch-review"])?;
    println!("state {}", git(&fork_dir, &["rev-parse", "--short", "HEAD"])?.trim());
    let t0 = utc(Timestamp::now());
    gh(&["workflow", "enable", "batch-review.yml", "-R", fork])?;
    gh(&["workflow", "run", "batch-review.yml", "-R", fork])?;
    let found = (0..12).find_map(|_| {
        sleep(Duration::from_secs(10));
        dispatcher_runs().ok()?.into_iter().find(|r| s(&r["created_at"]) >= t0.as_str())
    });
    match found {
        Some(r) => println!("dispatcher run {} {} https://github.com/{fork}/actions/runs/{}", r["id"], s(&r["status"]), r["id"]),
        None => println!("dispatched, but no run showed up within two minutes; check gh run list before dispatching again"),
    }
    Ok(())
}

// Notifications

#[derive(Serialize, Deserialize, Clone)]
struct Human {
    kind: String,
    author: String,
    at: String,
    body: String,
}

#[derive(Serialize, Deserialize, Clone)]
struct Thread {
    id: String,
    key: String,
    reason: String,
    kind: String,
    title: String,
    updated_at: String,
    state: Option<String>,
    node_id: Option<String>,
    action: String,
    why: String,
    human: Vec<Human>,
}

const API_REPOS: &str = "https://api.github.com/repos/";
const ITEM_COMMENTS: &str = "comments(last: 30) { nodes { author { login } createdAt body } }";

fn item_fields() -> String {
    format!(
        "__typename \
         ... on PullRequest {{ id title state merged author {{ login }} {ITEM_COMMENTS} \
           reviews(last: 20) {{ nodes {{ author {{ login }} submittedAt state body }} }} \
           reviewRequests(first: 20) {{ nodes {{ requestedReviewer {{ ... on User {{ login }} }} }} }} }} \
         ... on Issue {{ id title state author {{ login }} {ITEM_COMMENTS} }}"
    )
}

/// Returns the repository and number of a PR or issue thread.
fn thread_item(t: &Value) -> Option<(String, u64)> {
    let kind = s(&t["subject"]["type"]);
    let url = s(&t["subject"]["url"]);
    (kind == "PullRequest" || kind == "Issue")
        .then(|| url.rsplit('/').next()?.parse().ok())
        .flatten()
        .map(|n| (s(&t["repository"]["full_name"]).to_string(), n))
}

/// Fetches the PR or issue behind each thread, grouped by repository.
fn fetch_items(threads: &[Value]) -> Res<HashMap<(String, u64), Value>> {
    let by_repo = threads.iter().filter_map(thread_item).fold(BTreeMap::<String, BTreeSet<u64>>::new(), |mut m, (repo, n)| {
        m.entry(repo).or_default().insert(n);
        m
    });
    let fields = item_fields();
    by_repo.iter().try_fold(HashMap::new(), |acc, (repo, nums)| {
        let (owner, name) = repo.split_once('/').ok_or("bad repository name")?;
        let nums: Vec<u64> = nums.iter().copied().collect();
        nums.chunks(20).try_fold(acc, |mut acc, chunk| {
            let aliases = chunk
                .iter()
                .map(|n| format!("p{n}: issueOrPullRequest(number: {n}) {{ {fields} }}"))
                .collect::<Vec<_>>()
                .join(" ");
            let data = graphql(&format!(r#"{{ repository(owner: "{owner}", name: "{name}") {{ {aliases} }} }}"#))?;
            chunk
                .iter()
                .map(|n| (*n, &data["repository"][format!("p{n}")]))
                .filter(|(_, item)| item.is_object())
                .for_each(|(n, item)| {
                    acc.insert((repo.clone(), n), item.clone());
                });
            Ok::<_, Box<dyn Error>>(acc)
        })
    })
}

/// Collects comments, and reviews on the user's own PRs, since `since` from
/// people other than bots and the user, leaving out review results and
/// merge-bot commands.
fn human(item: &Value, me: &str, since: &str, own: bool) -> Vec<Human> {
    let comments = nodes(&item["comments"]).map(|c| Human {
        kind: "comment".into(),
        author: login(c).unwrap_or_default(),
        at: s(&c["createdAt"]).into(),
        body: s(&c["body"]).into(),
    });
    let reviews = nodes(&item["reviews"]).filter(|_| own).map(|r| Human {
        kind: format!("review {}", s(&r["state"]).to_lowercase()),
        author: login(r).unwrap_or_default(),
        at: s(&r["submittedAt"]).into(),
        body: s(&r["body"]).into(),
    });
    let mut out: Vec<Human> = comments
        .chain(reviews)
        .filter(|h| !h.author.is_empty() && !NOTIF_BOTS.contains(&h.author.as_str()) && h.author != me)
        .filter(|h| h.at.as_str() >= since)
        .filter(|h| !REVIEW_RESULTS.iter().any(|k| h.body.contains(k)))
        .filter(|h| !h.body.trim_start().starts_with("@NixOS/nixpkgs-merge-bot"))
        .collect();
    out.sort_by(|a, b| a.at.cmp(&b.at));
    out
}

fn item_state(item: &Value) -> String {
    if item["merged"] == true { "MERGED".into() } else { s(&item["state"]).into() }
}

/// Suggests LOOK (may need the user), CLEAR (unsubscribe and mark done) or
/// DONE (mark done, stay subscribed) for one thread.
fn suggest(reason: &str, kind: &str, item: Option<&Value>, me: &str, hum: &[Human]) -> (&'static str, String) {
    let Some(item) = item else {
        return ("DONE", format!("{kind} thread"));
    };
    let state = item_state(item);
    let lower = state.to_lowercase();
    let own = login(item).as_deref() == Some(me);
    let pinged = hum.iter().any(|h| h.body.contains(&format!("@{me}")));
    let requested = nodes(&item["reviewRequests"]).any(|r| r["requestedReviewer"]["login"] == me);
    match () {
        _ if reason == "manual" || reason == "subscribed" => {
            if pinged { ("LOOK", "manual subscription with a ping".into()) } else { ("DONE", "manual subscription".into()) }
        }
        _ if own && state == "OPEN" => {
            if hum.is_empty() { ("DONE", "the user's open PR".into()) } else { ("LOOK", "activity on the user's open PR".into()) }
        }
        _ if own => {
            if hum.is_empty() { ("CLEAR", format!("the user's PR, {lower}")) } else { ("LOOK", format!("activity on the user's {lower} PR")) }
        }
        _ if reason == "review_requested" => {
            if state == "OPEN" && requested { ("LOOK", "review still requested".into()) } else { ("CLEAR", "review request settled".into()) }
        }
        _ if ["mention", "team_mention", "assign"].contains(&reason) => ("LOOK", reason.into()),
        _ if pinged => ("LOOK", "the user is pinged".into()),
        _ if !hum.is_empty() => ("LOOK", "human comments; check whether they address the user's result".into()),
        _ => ("CLEAR", format!("no human activity, {lower}")),
    }
}

fn unread_threads(filter: &str) -> Res<Vec<Value>> {
    gh_lines(&["api", "--paginate", "notifications?all=false&per_page=100", "-q", filter])
}

/// Lists unread threads keyed by API path, such as NixOS/nixpkgs/pulls/123,
/// since bare numbers mix up repositories.
fn cmd_notif_scan(args: &Args) -> Res<()> {
    let me = s(&gh_json(&["api", "user"])?["login"]).to_string();
    let default_since = utc(Timestamp::now() - SignedDuration::from_hours(24 * 14));
    let threads = unread_threads(".[]")?;
    let items = fetch_items(&threads)?;
    let out: Vec<Thread> = threads
        .iter()
        .map(|t| {
            let kind = s(&t["subject"]["type"]).to_string();
            let url = s(&t["subject"]["url"]);
            let key = url
                .strip_prefix(API_REPOS)
                .map(String::from)
                .unwrap_or_else(|| format!("{}/{kind}/{}", s(&t["repository"]["full_name"]), s(&t["id"])));
            let item = thread_item(t).and_then(|k| items.get(&k));
            let since = args.one("--since").or(t["last_read_at"].as_str()).unwrap_or(&default_since);
            let own = item.is_some_and(|i| login(i).as_deref() == Some(me.as_str()));
            let hum = item.map(|i| human(i, &me, since, own)).unwrap_or_default();
            let (action, why) = suggest(s(&t["reason"]), &kind, item, &me, &hum);
            Thread {
                id: s(&t["id"]).into(),
                key,
                reason: s(&t["reason"]).into(),
                kind,
                title: s(&t["subject"]["title"]).into(),
                updated_at: s(&t["updated_at"]).into(),
                state: item.map(item_state),
                node_id: item.and_then(|i| i["id"].as_str()).map(String::from),
                action: action.into(),
                why,
                human: hum,
            }
        })
        .collect();
    let path = args.one("--out").map_or_else(|| work().join("notif.json"), PathBuf::from);
    save_pretty(&path, &out)?;
    let order = |a: &str| ["LOOK", "DONE", "CLEAR"].iter().position(|x| *x == a).unwrap_or(3);
    let mut sorted: Vec<&Thread> = out.iter().collect();
    sorted.sort_by_key(|t| order(&t.action));
    sorted.iter().for_each(|t| {
        println!(
            "{:5} {} [{}] {} {} ({})",
            t.action,
            t.key,
            t.reason,
            t.state.as_deref().unwrap_or(""),
            clip(&t.title, 70),
            t.why
        );
        if t.action == "LOOK" {
            t.human.iter().rev().take(4).rev().for_each(|h| println!("        {} {} {}: {}", h.kind, h.author, h.at, one_line(&h.body, 300)));
        }
    });
    let counts = out.iter().fold(BTreeMap::<&str, usize>::new(), |mut c, t| {
        *c.entry(t.action.as_str()).or_default() += 1;
        c
    });
    println!("unread {}: {counts:?}, scan saved to {}", out.len(), path.display());
    Ok(())
}

const UNSUBSCRIBE: &str = "mutation($id: ID!) { updateSubscription(input: {subscribableId: $id, state: UNSUBSCRIBED}) \
                           { subscribable { viewerSubscription } } }";
const SUBSCRIPTION: &str = "query($id: ID!) { node(id: $id) { ... on Subscribable { viewerSubscription } } }";

/// Reports whether the gh token holds the notifications scope, read from the
/// `X-OAuth-Scopes` header of a cheap request.
fn has_notifications_scope() -> Res<bool> {
    Ok(gh_with(&["api", "-i", "rate_limit"], None, 3)?
        .lines()
        .take_while(|l| !l.trim().is_empty())
        .find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("x-oauth-scopes")).map(|(_, v)| v.to_string()))
        .is_some_and(|v| v.split(',').any(|s| s.trim() == "notifications")))
}

/// Unsubscribes from a thread without the notifications scope.  The REST
/// thread subscription call with `ignored=true` is documented as a mute, but
/// GitHub records it as a plain unsubscription; the GraphQL state is read
/// back, and anything other than UNSUBSCRIBED stops the run.
fn unsubscribe_rest(thread: &str, node_id: &str) -> Res<String> {
    gh_with(&["api", "-X", "PUT", &format!("notifications/threads/{thread}/subscription"), "-F", "ignored=true"], None, 3)?;
    let state = s(&graphql_with(SUBSCRIPTION, json!({ "id": node_id }), 3)?["node"]["viewerSubscription"]).to_string();
    match state.as_str() {
        "UNSUBSCRIBED" => Ok(state),
        _ => Err(format!("thread {thread} is {state} after the REST unsubscription, stopping").into()),
    }
}

/// Applies a scan's triage.  CLEAR unsubscribes and marks the thread done,
/// DONE only marks it done, and LOOK threads stay untouched unless
/// overridden.  Threads that changed after the scan are skipped.  Without
/// the notifications token scope, unsubscribing goes through REST and
/// threads are marked read instead of done, since marking done needs it.
fn cmd_notif_clear(args: &Args) -> Res<()> {
    let scan: Vec<Thread> = load(args.pos(0)?)?;
    let keys: BTreeSet<&str> = scan.iter().map(|t| t.key.as_str()).collect();
    let overrides: Vec<(String, &str)> = [("--clear", "CLEAR"), ("--done", "DONE"), ("--keep", "KEEP")]
        .iter()
        .flat_map(|(flag, action)| args.many(flag).into_iter().map(move |k| (k, *action)))
        .collect();
    let unknown: Vec<&str> = overrides.iter().map(|(k, _)| k.as_str()).filter(|k| !keys.contains(k)).collect();
    if !unknown.is_empty() {
        return Err(format!("keys not in the scan: {unknown:?}").into());
    }
    let chosen: HashMap<&str, &str> = overrides.iter().map(|(k, a)| (k.as_str(), *a)).collect();
    let apply = args.has("--apply");
    let scoped = has_notifications_scope()?;
    if !scoped {
        println!("token lacks the notifications scope: unsubscribing through REST and marking threads read, not done");
    }
    let (finish, finished) = if scoped { ("DELETE", "done") } else { ("PATCH", "read") };
    let current: HashMap<String, String> = unread_threads(".[] | {id, updated_at}")?
        .iter()
        .map(|t| (s(&t["id"]).to_string(), s(&t["updated_at"]).to_string()))
        .collect();
    let scanned: BTreeSet<&str> = scan.iter().map(|t| t.id.as_str()).collect();
    let mut counts = BTreeMap::<String, usize>::new();
    for t in &scan {
        let wanted = chosen.get(t.key.as_str()).copied().unwrap_or(if t.action == "LOOK" { "KEEP" } else { t.action.as_str() });
        let action = if wanted == "CLEAR" && t.node_id.is_none() { "DONE" } else { wanted };
        let status = match current.get(&t.id) {
            None => "no longer unread, skipped".to_string(),
            Some(updated) if *updated != t.updated_at => "updated since the scan, skipped; rescan".into(),
            _ if action == "KEEP" => "kept unread".into(),
            _ if !apply => "planned".into(),
            _ => {
                let subscription = match (action, &t.node_id) {
                    ("CLEAR", Some(id)) if scoped => s(&graphql_with(UNSUBSCRIBE, json!({ "id": id }), 3)?["updateSubscription"]
                        ["subscribable"]["viewerSubscription"])
                    .to_string(),
                    ("CLEAR", Some(id)) => unsubscribe_rest(&t.id, id)?,
                    _ => String::new(),
                };
                gh_with(&["api", "-X", finish, &format!("notifications/threads/{}", t.id)], None, 3)?;
                sleep(Duration::from_millis(600));
                if subscription == "UNSUBSCRIBED" { format!("unsubscribed and {finished}") } else { finished.to_string() }
            }
        };
        println!("{action:5} {} {status}", t.key);
        *counts.entry(format!("{action} {status}")).or_default() += 1;
    }
    let new = current.keys().filter(|id| !scanned.contains(id.as_str())).count();
    if new > 0 {
        counts.insert("new since the scan".into(), new);
    }
    println!("{counts:?}");
    if !apply {
        println!("plan only; add --apply to act");
    }
    Ok(())
}
