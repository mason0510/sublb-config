/**
 * 价卡更新工具。算法名：锚点前插入并哈希闭合。
 * 保证：upsert 只在唯一顶层锚点行前插入一张新模型卡，锚点两侧字节不变，并写出该 JSON 字节的 sha256。hash 只按现有 JSON 字节重写 sha256。
 * 不保证：不改已有卡，不发明价格，不 pin，不重排整个文件，不处理重复顶层键，不串行化并发写入，不替代 verify 或 activate 脚本。
 * 输入：json 路径、sha 路径；upsert 另要模型名、before 锚点、卡片文件，以及可选 expect 与 expect-absent。
 * 触发：命令行子命令 upsert 或 hash。
 * 停止：参数缺失、模型已存在、锚点缺失或不唯一、卡片或价卡不是对象、期望不符、插入后解析失败、写盘失败。
 */

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/**
 * 保证：把参数交给分发，成功退出码 0，失败退出码 2。
 * 不保证：参数合法。非法参数只打印原因，不改文件。
 * 输入：进程参数，第一项是子命令。
 */
fn main() -> ExitCode {
    match dispatch(env::args().skip(1).collect()) {
        Ok(()) => ExitCode::from(0),
        Err(err) => {
            eprintln!("pricing-card: {err}");
            ExitCode::from(2)
        }
    }
}

/**
 * 保证：只执行 hash 或 upsert 其中一个子命令。
 * 不保证：未知子命令会改文件。那种返回错误。
 * 输入：去掉程序名后的参数列表。
 */
fn dispatch(args: Vec<String>) -> Result<(), String> {
    let command = args.first().map(String::as_str).unwrap_or("");
    match command {
        "hash" => hash_files(&parse_hash(&args[1..])?),
        "upsert" => upsert_files(&parse_upsert(&args[1..])?),
        _ => Err(usage()),
    }
}

/**
 * 保证：返回用法说明，指出两个子命令和必填参数。
 * 不保证：包含生产 pin 或密钥读取步骤。那些不在本工具里。
 * 输入：无。
 */
fn usage() -> String {
    [
        "用法：",
        "  pricing-card hash --json <价卡.json> --sha <价卡.sha256>",
        "  pricing-card upsert --json <价卡.json> --sha <价卡.sha256> \\",
        "    --model <模型名> --before <锚点模型> --card <卡片.json> \\",
        "    [--expect 字段=JSON值] [--expect-absent 字段]",
        "价格只来自卡片文件。本工具不发明价格，也不 pin。",
    ]
    .join("\n")
}

/**
 * 保证：hash 子命令必须同时给出 json 与 sha 路径。
 * 不保证：路径存在。存在性留给读文件时检查。
 * 输入：hash 之后的参数。
 */
fn parse_hash(args: &[String]) -> Result<HashArgs, String> {
    let mut json = None;
    let mut sha = None;
    let mut index = 0;
    while index < args.len() {
        let flag = args[index].as_str();
        let value = args.get(index + 1).ok_or_else(|| format!("缺少参数值：{flag}"))?;
        match flag {
            "--json" => json = Some(PathBuf::from(value)),
            "--sha" => sha = Some(PathBuf::from(value)),
            other => return Err(format!("未知参数：{other}\n{}", usage())),
        }
        index += 2;
    }
    Ok(HashArgs {
        json: json.ok_or_else(|| format!("缺少 --json\n{}", usage()))?,
        sha: sha.ok_or_else(|| format!("缺少 --sha\n{}", usage()))?,
    })
}

/**
 * 保证：upsert 收齐路径、模型名、锚点和卡片，并保留重复的 expect。
 * 不保证：expect 右值已经是合法 JSON。那种在校验卡片时拒绝。
 * 输入：upsert 之后的参数。
 */
fn parse_upsert(args: &[String]) -> Result<UpsertArgs, String> {
    let mut json = None;
    let mut sha = None;
    let mut model = None;
    let mut before = None;
    let mut card = None;
    let mut expects = Vec::new();
    let mut absent = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let flag = args[index].as_str();
        let value = args.get(index + 1).ok_or_else(|| format!("缺少参数值：{flag}"))?;
        match flag {
            "--json" => json = Some(PathBuf::from(value)),
            "--sha" => sha = Some(PathBuf::from(value)),
            "--model" => model = Some(value.clone()),
            "--before" => before = Some(value.clone()),
            "--card" => card = Some(PathBuf::from(value)),
            "--expect" => expects.push(split_expect(value)?),
            "--expect-absent" => absent.push(value.clone()),
            other => return Err(format!("未知参数：{other}\n{}", usage())),
        }
        index += 2;
    }
    Ok(UpsertArgs {
        json: json.ok_or_else(|| format!("缺少 --json\n{}", usage()))?,
        sha: sha.ok_or_else(|| format!("缺少 --sha\n{}", usage()))?,
        model: model.ok_or_else(|| format!("缺少 --model\n{}", usage()))?,
        before: before.ok_or_else(|| format!("缺少 --before\n{}", usage()))?,
        card: card.ok_or_else(|| format!("缺少 --card\n{}", usage()))?,
        expects,
        absent,
    })
}

/**
 * 保证：按第一个等号拆成字段名和 JSON 文本。
 * 不保证：右值可解析。空字段名返回错误。
 * 输入：expect 参数原文，形如 字段=JSON值。
 */
fn split_expect(raw: &str) -> Result<(String, String), String> {
    let (key, value) = raw.split_once('=').ok_or_else(|| format!("expect 缺少等号：{raw}"))?;
    if key.is_empty() {
        return Err(format!("expect 字段名为空：{raw}"));
    }
    Ok((key.to_string(), value.to_string()))
}

struct HashArgs {
    json: PathBuf,
    sha: PathBuf,
}

struct UpsertArgs {
    json: PathBuf,
    sha: PathBuf,
    model: String,
    before: String,
    card: PathBuf,
    expects: Vec<(String, String)>,
    absent: Vec<String>,
}

/**
 * 保证：确认 JSON 是对象后，只按文件原字节重写 sha256，不改 JSON。
 * 不保证：json 与 sha 是同一路径时仍会写入。那种情况直接拒绝。
 * 输入：json 与 sha 路径，两者必须不同。
 */
fn hash_files(args: &HashArgs) -> Result<(), String> {
    ensure_distinct(&[(&args.json, &args.sha)])?;
    let bytes = fs::read(&args.json).map_err(|err| format!("读 JSON 失败：{err}"))?;
    let parsed: Value = serde_json::from_slice(&bytes).map_err(|err| format!("价卡不是 JSON：{err}"))?;
    if !parsed.is_object() {
        return Err("价卡不是对象".to_string());
    }
    let line = sha256_line(&bytes);
    write_atomic(&args.sha, line.as_bytes())?;
    println!("pricing-card: hash sha={}", line.trim_end());
    Ok(())
}

/**
 * 保证：正式文件要么仍是调用前的字节，要么变成新字节。先写临时文件再改名。
 * 不保证：改名失败后临时文件一定被清掉。清不掉时它以 .tmp 结尾，不替代正式文件。
 * 输入：正式路径和要写入的字节。
 */
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = tmp_path(path);
    fs::write(&tmp, bytes).map_err(|err| format!("写临时文件失败：{err}"))?;
    fs::rename(&tmp, path).map_err(|err| {
        let _ = fs::remove_file(&tmp);
        format!("替换文件失败：{err}")
    })
}

/**
 * 保证：校验卡片期望后插入新卡，并同时替换 JSON 与 sha256。
 * 不保证：模型已存在或期望不符时会落盘。那种情况返回错误且不写正式文件。
 * 输入：upsert 参数。卡片文件必须是一个 JSON 对象。
 */
fn upsert_files(args: &UpsertArgs) -> Result<(), String> {
    ensure_distinct(&[(&args.json, &args.sha), (&args.json, &args.card), (&args.sha, &args.card)])?;
    let json_text = fs::read_to_string(&args.json).map_err(|err| format!("读 JSON 失败：{err}"))?;
    let card_text = fs::read_to_string(&args.card).map_err(|err| format!("读卡片失败：{err}"))?;
    let card: Value = serde_json::from_str(&card_text).map_err(|err| format!("卡片不是 JSON：{err}"))?;
    let card_map = card.as_object().ok_or("卡片不是对象")?;
    check_expects(card_map, &args.expects, &args.absent)?;
    let next = upsert_text(&json_text, &args.model, &args.before, &card_text)?;
    let parsed: Value = serde_json::from_str(&next).map_err(|err| format!("插入后无法解析：{err}"))?;
    let written = parsed
        .get(&args.model)
        .ok_or_else(|| format!("插入后缺少模型：{}", args.model))?;
    if written != &card {
        return Err("插入后的模型对象与卡片不一致".to_string());
    }
    let line = sha256_line(next.as_bytes());
    commit_pair(&args.json, &args.sha, next.as_bytes(), line.as_bytes())?;
    println!(
        "pricing-card: upsert model={} sha={}",
        args.model,
        line.trim_end()
    );
    Ok(())
}

/**
 * 保证：卡片含全部 expect，且不含 expect-absent 字段。
 * 不保证：未列出的字段有官方价格。那些字段只按卡片原样写入。
 * 输入：卡片对象、expect 列表、必须缺席的字段名。
 */
fn check_expects(card: &Map<String, Value>, expects: &[(String, String)], absent: &[String]) -> Result<(), String> {
    for (key, raw) in expects {
        let expected: Value = serde_json::from_str(raw).map_err(|err| format!("expect 不是 JSON：{key}={raw} ({err})"))?;
        match card.get(key) {
            Some(actual) if actual == &expected => {}
            Some(actual) => return Err(format!("expect 不符：{key} 卡片={actual} 期望={expected}")),
            None => return Err(format!("expect 字段不在卡片里：{key}")),
        }
    }
    for key in absent {
        if card.contains_key(key) {
            return Err(format!("卡片不应包含字段：{key}"));
        }
    }
    Ok(())
}

/**
 * 保证：返回插入后的完整文本；锚点两侧字节与原文一致，且只多出目标模型。
 * 不保证：模型已存在、锚点不唯一、卡片不是对象时返回成功。那些情况返回错误。
 * 输入：原 JSON 文本、模型名、锚点键、卡片 JSON 文本。
 */
fn upsert_text(json_text: &str, model: &str, before: &str, card_text: &str) -> Result<String, String> {
    validate_key(model)?;
    validate_key(before)?;
    if model == before {
        return Err("模型名不能等于锚点".to_string());
    }
    let old: Value = serde_json::from_str(json_text).map_err(|err| format!("原价卡不是 JSON：{err}"))?;
    let old_map = old.as_object().ok_or("原价卡不是对象")?;
    if old_map.contains_key(model) {
        return Err(format!("模型已存在：{model}"));
    }
    if !old_map.contains_key(before) {
        return Err(format!("锚点模型不存在：{before}"));
    }
    let card: Value = serde_json::from_str(card_text).map_err(|err| format!("卡片不是 JSON：{err}"))?;
    if !card.is_object() {
        return Err("卡片不是对象".to_string());
    }
    let entry = render_entry(model, &card, card_text)?;
    let marker = format!("  \"{before}\": {{");
    let hits = marker_offsets(json_text, &marker);
    if hits.len() != 1 {
        return Err(format!("锚点行必须唯一，实际 {} 处：{marker}", hits.len()));
    }
    let at = hits[0];
    let mut next = String::with_capacity(json_text.len() + entry.len() + 1);
    next.push_str(&json_text[..at]);
    next.push_str(&entry);
    next.push('\n');
    next.push_str(&json_text[at..]);
    if !next.starts_with(&json_text[..at]) || !next.ends_with(&json_text[at..]) {
        return Err("插入破坏了锚点两侧字节".to_string());
    }
    let parsed: Value = serde_json::from_str(&next).map_err(|err| format!("插入后 JSON 无法解析：{err}"))?;
    let new_map = parsed.as_object().ok_or("插入后不是对象")?;
    if new_map.len() != old_map.len() + 1 || !new_map.contains_key(model) {
        return Err("插入后键集合不对".to_string());
    }
    for key in old_map.keys() {
        if new_map.get(key) != old_map.get(key) {
            return Err(format!("插入改动了已有模型：{key}"));
        }
    }
    if new_map.get(model) != Some(&card) {
        return Err("插入后的模型对象与卡片不一致".to_string());
    }
    Ok(next)
}

/**
 * 保证：键名非空，且不含引号、反斜杠或控制字符。
 * 不保证：键名已经出现在价卡里。那是调用方的事。
 * 输入：模型名或锚点名。
 */
fn validate_key(key: &str) -> Result<(), String> {
    if key.is_empty() || key.chars().any(|ch| ch.is_control() || matches!(ch, '"' | '\\')) {
        return Err(format!("键名非法：{key}"));
    }
    Ok(())
}

/**
 * 保证：返回与整行完全等于锚点的起始字节偏移。
 * 不保证：行内子串也算锚点。只有去掉换行后整行相等才计数。
 * 输入：全文和锚点行，锚点行不含换行。
 */
fn marker_offsets(text: &str, marker: &str) -> Vec<usize> {
    let mut hits = Vec::new();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\n', '\r']);
        if bare == marker {
            hits.push(offset);
        }
        offset += line.len();
    }
    hits
}

/**
 * 保证：用卡片原文里的数字记号渲染顶层条目，科学计数法不被改写。
 * 不保证：卡片里的数字记号数量与解析结果不一致时仍输出。那种情况返回错误。
 * 输入：模型名、已解析卡片、卡片原文。
 */
fn render_entry(model: &str, card: &Value, card_text: &str) -> Result<String, String> {
    let tokens = number_tokens(card_text)?;
    let mut cursor = tokens.into_iter();
    let body = emit_value(card, &mut cursor, 2)?;
    if cursor.next().is_some() {
        return Err("数字记号比解析结果多".to_string());
    }
    Ok(format!("  \"{model}\": {body},"))
}

/**
 * 保证：按文档顺序抽出字符串之外的数字记号。
 * 不保证：字符串里的金额或日期也算数字。那些保持在字符串里。
 * 输入：卡片 JSON 原文。
 */
fn number_tokens(text: &str) -> Result<Vec<String>, String> {
    let bytes = text.as_bytes();
    let mut index = 0;
    let mut tokens = Vec::new();
    while index < bytes.len() {
        if bytes[index] == b'"' {
            index = skip_string(bytes, index)?;
            continue;
        }
        if bytes[index].is_ascii_digit() || (bytes[index] == b'-' && index + 1 < bytes.len() && bytes[index + 1].is_ascii_digit()) {
            let start = index;
            index += 1;
            while index < bytes.len() && is_number_byte(bytes[index]) {
                index += 1;
            }
            tokens.push(text[start..index].to_string());
            continue;
        }
        index += 1;
    }
    Ok(tokens)
}

/**
 * 保证：从开引号跳到闭合引号的下一字节。
 * 不保证：未闭合字符串能跳过。那种情况返回错误。
 * 输入：原文字节和开引号下标。
 */
fn skip_string(bytes: &[u8], start: usize) -> Result<usize, String> {
    let mut index = start + 1;
    while index < bytes.len() {
        if bytes[index] == b'\\' {
            index += 2;
            continue;
        }
        if bytes[index] == b'"' {
            return Ok(index + 1);
        }
        index += 1;
    }
    Err("卡片字符串没有闭合".to_string())
}

/**
 * 保证：数字记号里只承认数字、小数点、指数符号。
 * 不保证：单独的正负号是数字。调用方先确认有数字开头。
 * 输入：一个字节。
 */
fn is_number_byte(byte: u8) -> bool {
    byte.is_ascii_digit() || matches!(byte, b'.' | b'e' | b'E' | b'+' | b'-')
}

/**
 * 保证：按值类型渲染，数字使用原文记号，对象键顺序与解析顺序一致。
 * 不保证：把数字重新格式化成十进制小数。记号用完时返回错误。
 * 输入：值、剩余数字记号、当前花括号缩进。
 */
fn emit_value(value: &Value, tokens: &mut std::vec::IntoIter<String>, brace_indent: usize) -> Result<String, String> {
    match value {
        Value::Null => Ok("null".to_string()),
        Value::Bool(true) => Ok("true".to_string()),
        Value::Bool(false) => Ok("false".to_string()),
        Value::Number(_) => tokens.next().ok_or_else(|| "数字记号不够".to_string()),
        Value::String(text) => serde_json::to_string(text).map_err(|err| format!("字符串无法编码：{err}")),
        Value::Array(items) => emit_array(items, tokens, brace_indent),
        Value::Object(map) => emit_object(map, tokens, brace_indent),
    }
}

/**
 * 保证：数组项每行缩进比括号多两格，空数组输出 []。
 * 不保证：把数组压成一行。非空数组保持多行。
 * 输入：数组、数字记号、括号缩进。
 */
fn emit_array(items: &[Value], tokens: &mut std::vec::IntoIter<String>, brace_indent: usize) -> Result<String, String> {
    if items.is_empty() {
        return Ok("[]".to_string());
    }
    let mut out = String::from("[\n");
    let item_indent = brace_indent + 2;
    for (index, item) in items.iter().enumerate() {
        out.push_str(&" ".repeat(item_indent));
        out.push_str(&emit_value(item, tokens, item_indent)?);
        if index + 1 != items.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str(&" ".repeat(brace_indent));
    out.push(']');
    Ok(out)
}

/**
 * 保证：对象字段每行缩进比括号多两格，空对象输出 {}。
 * 不保证：按字母重排键。键顺序来自 preserve_order 解析结果。
 * 输入：对象、数字记号、括号缩进。
 */
fn emit_object(map: &Map<String, Value>, tokens: &mut std::vec::IntoIter<String>, brace_indent: usize) -> Result<String, String> {
    if map.is_empty() {
        return Ok("{}".to_string());
    }
    let mut out = String::from("{\n");
    let field_indent = brace_indent + 2;
    for (index, (key, value)) in map.iter().enumerate() {
        out.push_str(&" ".repeat(field_indent));
        out.push_str(&serde_json::to_string(key).map_err(|err| format!("键名无法编码：{err}"))?);
        out.push_str(": ");
        out.push_str(&emit_value(value, tokens, field_indent)?);
        if index + 1 != map.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str(&" ".repeat(brace_indent));
    out.push('}');
    Ok(out)
}

/**
 * 保证：返回 64 位小写十六进制 sha256，并带一个换行。
 * 不保证：对 JSON 做规范化后再哈希。哈希的是传入字节。
 * 输入：要哈希的原始字节。
 */
fn sha256_line(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut line = String::with_capacity(65);
    for byte in digest {
        line.push_str(&format!("{byte:02x}"));
    }
    line.push('\n');
    line
}

/**
 * 保证：同一对路径相同时拒绝，避免临时文件互相覆盖。
 * 不保证：比较的是字面路径。不同写法指向同一文件时看不出来。
 * 输入：要两两不同的路径对。
 */
fn ensure_distinct(pairs: &[(&Path, &Path)]) -> Result<(), String> {
    for (left, right) in pairs {
        if left == right {
            return Err(format!("路径不能相同：{}", left.display()));
        }
    }
    Ok(())
}

/**
 * 保证：JSON 与 sha256 一起换成新字节；sha 改名失败时把 JSON 恢复成调用前字节。
 * 不保证：进程在两次改名之间被杀死时两个正式文件仍一致。临时文件以 .tmp 结尾，不替代正式文件。
 * 输入：两个正式路径，以及要写入的 JSON 字节和 sha 字节。
 */
fn commit_pair(json_path: &Path, sha_path: &Path, json_bytes: &[u8], sha_bytes: &[u8]) -> Result<(), String> {
    let json_tmp = tmp_path(json_path);
    let sha_tmp = tmp_path(sha_path);
    let json_bak = backup_path(json_path);
    fs::write(&json_tmp, json_bytes).map_err(|err| format!("写 JSON 临时文件失败：{err}"))?;
    if let Err(err) = fs::write(&sha_tmp, sha_bytes) {
        let _ = fs::remove_file(&json_tmp);
        return Err(format!("写 sha 临时文件失败：{err}"));
    }
    if json_path.exists() {
        fs::copy(json_path, &json_bak).map_err(|err| format!("备份 JSON 失败：{err}"))?;
    }
    if let Err(err) = fs::rename(&json_tmp, json_path) {
        let _ = fs::remove_file(&json_tmp);
        let _ = fs::remove_file(&sha_tmp);
        return Err(format!("替换 JSON 失败：{err}"));
    }
    if let Err(err) = fs::rename(&sha_tmp, sha_path) {
        if json_bak.exists() {
            let _ = fs::rename(&json_bak, json_path);
        }
        let _ = fs::remove_file(&sha_tmp);
        return Err(format!("替换 sha 失败，已尝试恢复 JSON：{err}"));
    }
    if json_bak.exists() {
        let _ = fs::remove_file(&json_bak);
    }
    Ok(())
}

/**
 * 保证：临时路径是原路径加 .tmp，不覆盖另一个正式价卡文件。
 * 不保证：并发写同一路径时临时名唯一。本工具一次只写一对文件。
 * 输入：正式文件路径。
 */
fn tmp_path(path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.tmp", path.display()))
}

/**
 * 保证：备份路径是原路径加 .bak，只用于这次替换失败后恢复。
 * 不保证：备份会长期保留。成功后调用方删除它。
 * 输入：正式 JSON 路径。
 */
fn backup_path(path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.bak", path.display()))
}

#[cfg(test)]
#[allow(unused_doc_comments)]
mod tests {
    use super::*;

    /**
     * 保证：构造一张含科学计数法的最小价卡。
     * 不保证：这是官方价格。测试只用它检查字节保持。
     * 输入：无。
     */
    fn sample_json() -> String {
        "{\n  \"gemini-4-carbon\": {\n    \"input_cost_per_token\": 2e-6\n  },\n  \"gemini-4-neon\": {\n    \"input_cost_per_token\": 3e-6\n  }\n}\n".to_string()
    }

    /**
     * 保证：构造待插入卡片，数字保持科学计数法。
     * 不保证：卡片含缓存写价格。测试卡片故意不含该字段。
     * 输入：无。
     */
    fn sample_card() -> String {
        "{\n  \"input_cost_per_token\": 1.5e-6,\n  \"output_cost_per_token\": 7.5e-6,\n  \"cache_read_input_token_cost\": 7.5e-8\n}\n".to_string()
    }

    #[test]
    /**
     * 保证：插入后碳和氖的原文还在，氢的科学计数法不被改成小数。
     * 不保证：官方价卡文件已被修改。本测试只跑内存文本。
     */
    fn insert_keeps_other_models_and_number_text() {
        let original = sample_json();
        let card = sample_card();
        let next = upsert_text(&original, "gemini-4-hydrogen", "gemini-4-neon", &card).unwrap();
        let neon_at = original.find("  \"gemini-4-neon\": {").unwrap();
        assert!(next.starts_with(&original[..neon_at]));
        assert!(next.ends_with(&original[neon_at..]));
        assert!(next.find("gemini-4-hydrogen").unwrap() < next.find("gemini-4-neon").unwrap());
        assert!(next.contains("1.5e-6"));
        assert!(next.contains("7.5e-6"));
        assert!(next.contains("7.5e-8"));
        assert!(!next.contains("0.0000015"));
        assert!(!next.contains("cache_creation_input_token_cost"));
        let parsed: Value = serde_json::from_str(&next).unwrap();
        assert_eq!(parsed["gemini-4-carbon"]["input_cost_per_token"], serde_json::json!(2e-6));
    }

    #[test]
    /**
     * 保证：同一锚点行出现两次时拒绝，不返回插入文本。
     * 不保证：重复键会被解析器静默合并后继续。本函数先按行拒绝。
     */
    fn duplicate_marker_is_rejected() {
        let text = "{\n  \"gemini-4-neon\": {\n    \"input_cost_per_token\": 3e-6\n  },\n  \"gemini-4-neon\": {\n    \"input_cost_per_token\": 3e-6\n  }\n}\n";
        let err = upsert_text(text, "gemini-4-hydrogen", "gemini-4-neon", &sample_card()).unwrap_err();
        assert!(err.contains("锚点行必须唯一"), "{err}");
    }

    #[test]
    /**
     * 保证：目标模型已经在价卡里时拒绝插入。
     * 不保证：会覆盖旧价格。覆盖不是本工具的动作。
     */
    fn existing_model_is_rejected() {
        let text = "{\n  \"gemini-4-hydrogen\": {\n    \"input_cost_per_token\": 1e-6\n  },\n  \"gemini-4-neon\": {\n    \"input_cost_per_token\": 3e-6\n  }\n}\n";
        let err = upsert_text(text, "gemini-4-hydrogen", "gemini-4-neon", &sample_card()).unwrap_err();
        assert!(err.contains("模型已存在"), "{err}");
    }

    #[test]
    /**
     * 保证：卡片含必须缺席的字段时，期望检查失败。
     * 不保证：缺席字段会在渲染时被删掉。检查失败就不该渲染。
     */
    fn absent_field_present_is_rejected() {
        let card = serde_json::json!({"cache_creation_input_token_cost": 1.25e-7});
        let map = card.as_object().unwrap();
        let err = check_expects(map, &[], &["cache_creation_input_token_cost".to_string()]).unwrap_err();
        assert!(err.contains("不应包含"), "{err}");
    }

    #[test]
    /**
     * 保证：哈希行是 64 位小写十六进制加一个换行。
     * 不保证：哈希对应某张官方价卡。这里只哈希固定字节。
     */
    fn hash_line_is_64_hex_plus_newline() {
        let line = sha256_line(b"{}");
        assert_eq!(line.len(), 65);
        assert!(line.ends_with('\n'));
        assert!(line.trim_end().chars().all(|ch| ch.is_ascii_hexdigit() && !ch.is_ascii_uppercase()));
    }
}
