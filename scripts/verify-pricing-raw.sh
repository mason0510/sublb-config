#!/usr/bin/env bash
# 校验 SubLB 自维护 pricing raw 文件：必须使用文件级 raw URL，禁止使用目录 URL。
set -euo pipefail

OWNER="${OWNER:-mason0510}"
REPO="${REPO:-sublb-config}"
REF="${1:-${REF:-$(git rev-parse HEAD 2>/dev/null || echo main)}}"
RAW_BASE="https://raw.githubusercontent.com/${OWNER}/${REPO}/${REF}/pricing"
JSON_URL="${RAW_BASE}/model_prices_and_context_window.json"
SHA_URL="${RAW_BASE}/model_prices_and_context_window.sha256"
WORK_DIR="${WORK_DIR:-$(mktemp -d)}"
KEEP_WORK_DIR="${KEEP_WORK_DIR:-0}"
ARCHIVE_ROOT="${ARCHIVE_ROOT:-${TMPDIR:-/tmp}/sublb-pricing-verify-archive}"

log() { printf '[pricing raw verify] %s\n' "$*"; }
fail() { printf '[pricing raw verify][错误] %s\n' "$*" >&2; exit 1; }

cleanup() {
  if [[ "${KEEP_WORK_DIR}" != "1" && -n "${WORK_DIR:-}" && -d "$WORK_DIR" ]]; then
    mkdir -p "$ARCHIVE_ROOT"
    archive_path="${ARCHIVE_ROOT}/$(basename "$WORK_DIR").$(date +%s)"
    mv "$WORK_DIR" "$archive_path"
    log "work_dir_archived=${archive_path}"
  fi
}
trap cleanup EXIT

mkdir -p "$WORK_DIR"
JSON_FILE="$WORK_DIR/model_prices_and_context_window.json"
SHA_FILE="$WORK_DIR/model_prices_and_context_window.sha256"

log "ref=${REF}"
log "json_url=${JSON_URL}"
log "sha_url=${SHA_URL}"
log "work_dir=${WORK_DIR}"

# 目录 raw URL 应该不可用；这一步用于防止把 /pricing/ 当成 remote_url。
cat >"$WORK_DIR/raw-dir.hurl" <<EOF
GET ${RAW_BASE}/
HTTP *
[Asserts]
status != 200
EOF
hurl -o "$WORK_DIR/raw_dir_response.txt" "$WORK_DIR/raw-dir.hurl" >/dev/null || fail "目录 raw URL 意外返回 200，请勿使用目录 URL：${RAW_BASE}/"
log "directory_url_status=non-200（预期非 200）"

cat >"$WORK_DIR/raw-json.hurl" <<EOF
GET ${JSON_URL}
HTTP 200
EOF
cat >"$WORK_DIR/raw-sha.hurl" <<EOF
GET ${SHA_URL}
HTTP 200
EOF
hurl -o "$JSON_FILE" "$WORK_DIR/raw-json.hurl" >/dev/null || fail "pricing raw JSON 下载失败"
hurl -o "$SHA_FILE" "$WORK_DIR/raw-sha.hurl" >/dev/null || fail "pricing raw SHA256 下载失败"

EXPECTED_SHA="$(tr -d '[:space:]' < "$SHA_FILE")"
ACTUAL_SHA="$(shasum -a 256 "$JSON_FILE" | awk '{print $1}')"
[[ -n "$EXPECTED_SHA" ]] || fail "sha256 文件为空"
[[ "$EXPECTED_SHA" == "$ACTUAL_SHA" ]] || fail "sha256 不一致 expected=${EXPECTED_SHA} actual=${ACTUAL_SHA}"
log "sha256_ok=${ACTUAL_SHA}"

python3 - "$JSON_FILE" <<'PY'
import json, sys
path = sys.argv[1]
with open(path, 'r', encoding='utf-8') as f:
    data = json.load(f)
required = {
    'claude-opus-4-6': (5e-06, 5e-07, 6.25e-06, 1e-05, 2.5e-05),
    'claude-opus-4-7': (5e-06, 5e-07, 6.25e-06, 1e-05, 2.5e-05),
    'claude-opus-4-8': (5e-06, 5e-07, 6.25e-06, 1e-05, 2.5e-05),
    'claude-opus-5': (5e-06, 5e-07, 6.25e-06, 1e-05, 2.5e-05),
    'claude-opus-5-5': (4e-06, 2e-07, 5e-06, 8e-06, 2e-05),
    'claude-opus-5-6': (4e-06, 2e-07, 5e-06, 8e-06, 2e-05),
    'claude-sonnet-5': (2e-06, 2e-07, 2.5e-06, 4e-06, 1e-05),
    'claude-sonnet-5-5': (2e-06, 2e-07, 2.5e-06, 4e-06, 1e-05),
    'claude-fable-5': (1e-05, 1e-06, 1.25e-05, 2e-05, 5e-05),
    'claude-fable-5-1': (1e-05, 1e-06, 1.25e-05, 2e-05, 5e-05),
}
keys = [
    'input_cost_per_token',
    'cache_read_input_token_cost',
    'cache_creation_input_token_cost',
    'cache_creation_input_token_cost_above_1hr',
    'output_cost_per_token',
]
print(f'[pricing raw verify] models_count={len(data)}')
for model, expected in required.items():
    item = data.get(model)
    if not item:
        raise SystemExit(f'[pricing raw verify][错误] missing_model={model}')
    actual = tuple(item.get(k) for k in keys)
    if actual != expected:
        raise SystemExit(f'[pricing raw verify][错误] price_mismatch model={model} actual={actual} expected={expected}')
    print('[pricing raw verify] model_ok=' + model + ' ' + ' '.join(f'{k}={item.get(k)}' for k in keys))

opus56 = data.get('claude-opus-5-6') or {}
opus56_extra = {
    'max_input_tokens': 1000000,
    'max_output_tokens': 128000,
    'max_tokens': 128000,
}
for key, expected in opus56_extra.items():
    actual = opus56.get(key)
    if actual != expected:
        raise SystemExit(
            f'[pricing raw verify][错误] price_mismatch model=claude-opus-5-6 key={key} '
            f'actual={actual} expected={expected}'
        )
opus56_absent = (
    'input_cost_per_token_above_200k_tokens',
    'output_cost_per_token_above_200k_tokens',
    'cache_read_input_token_cost_above_200k_tokens',
    'cache_creation_input_token_cost_above_200k_tokens',
    'long_context_input_token_threshold',
)
for key in opus56_absent:
    if key in opus56:
        raise SystemExit(
            f'[pricing raw verify][错误] price_mismatch model=claude-opus-5-6 '
            f'key={key} actual=present expected=absent'
        )
print('[pricing raw verify] model_ok=claude-opus-5-6 ' + ' '.join(
    f'{key}={opus56.get(key)}' for key in opus56_extra
) + ' long_context_surcharge=absent')

required_gpt56 = {
    'gpt-5.6-sol': (5e-06, 3e-05, 6.25e-06, 5e-07),
    'gpt-5.6-terra': (2e-06, 1.2e-05, 2.5e-06, 2e-07),
    'gpt-5.6-luna': (2e-07, 1.2e-06, 2.5e-07, 2e-08),
    'gpt-6-astra': (1e-05, 5e-05, 1.25e-05, 1e-06),
    'gpt-6.1-sol': (2e-06, 1e-05, 2.5e-06, 1e-07),
    'gpt-6.2-astra': (8e-06, 4e-05, 1e-05, 4e-07),
    'gpt-6.3-astra': (8e-06, 4e-05, 1e-05, 4e-07),
}
gpt56_keys = [
    'input_cost_per_token',
    'output_cost_per_token',
    'cache_creation_input_token_cost',
    'cache_read_input_token_cost',
]
for model, expected in required_gpt56.items():
    item = data.get(model)
    if not item:
        raise SystemExit(f'[pricing raw verify][错误] missing_model={model}')
    actual = tuple(item.get(k) for k in gpt56_keys)
    if actual != expected:
        raise SystemExit(f'[pricing raw verify][错误] price_mismatch model={model} actual={actual} expected={expected}')
    print('[pricing raw verify] model_ok=' + model + ' ' + ' '.join(f'{k}={item.get(k)}' for k in gpt56_keys))

sol61 = data.get('gpt-6.1-sol') or {}
sol61_extra = {
    'long_context_input_token_threshold': 272000,
    'long_context_input_cost_multiplier': 2.0,
    'long_context_output_cost_multiplier': 1.5,
    'max_input_tokens': 1050000,
    'max_output_tokens': 128000,
}
for key, expected in sol61_extra.items():
    actual = sol61.get(key)
    if actual != expected:
        raise SystemExit(
            f'[pricing raw verify][错误] price_mismatch model=gpt-6.1-sol key={key} '
            f'actual={actual} expected={expected}'
        )
print('[pricing raw verify] model_ok=gpt-6.1-sol ' + ' '.join(
    f'{key}={sol61.get(key)}' for key in sol61_extra
))

astra62 = data.get('gpt-6.2-astra') or {}
astra62_extra = {
    'long_context_input_token_threshold': 272000,
    'long_context_input_cost_multiplier': 2.0,
    'long_context_output_cost_multiplier': 1.5,
    'max_input_tokens': 922000,
    'max_output_tokens': 128000,
}
for key, expected in astra62_extra.items():
    actual = astra62.get(key)
    if actual != expected:
        raise SystemExit(
            f'[pricing raw verify][错误] price_mismatch model=gpt-6.2-astra key={key} '
            f'actual={actual} expected={expected}'
        )
print('[pricing raw verify] model_ok=gpt-6.2-astra ' + ' '.join(
    f'{key}={astra62.get(key)}' for key in astra62_extra
))

astra63 = data.get('gpt-6.3-astra') or {}
astra63_extra = {
    'long_context_input_token_threshold': 272000,
    'long_context_input_cost_multiplier': 2.0,
    'long_context_output_cost_multiplier': 1.5,
    'cache_creation_input_token_cost_above_1hr': 2e-05,
    'max_input_tokens': 922000,
    'max_output_tokens': 128000,
}
for key, expected in astra63_extra.items():
    actual = astra63.get(key)
    if actual != expected:
        raise SystemExit(
            f'[pricing raw verify][错误] price_mismatch model=gpt-6.3-astra key={key} '
            f'actual={actual} expected={expected}'
        )
print('[pricing raw verify] model_ok=gpt-6.3-astra ' + ' '.join(
    f'{key}={astra63.get(key)}' for key in astra63_extra
))

haiku55 = data.get('claude-haiku-5-5') or {}
haiku55_fields = {
    'input_cost_per_token': 1e-07,
    'output_cost_per_token': 5e-07,
    'cache_read_input_token_cost': 1e-08,
    'cache_creation_input_token_cost': 1.25e-07,
    'long_context_input_token_threshold': 100000,
    'long_context_input_cost_multiplier': 5.0,
    'long_context_output_cost_multiplier': 5.0,
    'max_input_tokens': 1000000,
    'max_output_tokens': 128000,
}
for key, expected in haiku55_fields.items():
    actual = haiku55.get(key)
    if actual != expected:
        raise SystemExit(
            f'[pricing raw verify][错误] price_mismatch model=claude-haiku-5-5 key={key} '
            f'actual={actual} expected={expected}'
        )
print('[pricing raw verify] model_ok=claude-haiku-5-5 ' + ' '.join(
    f'{key}={haiku55.get(key)}' for key in haiku55_fields
))

hydrogen = data.get('gemini-4-hydrogen') or {}
hydrogen_fields = {
    'input_cost_per_token': 1.5e-06,
    'output_cost_per_token': 7.5e-06,
    'cache_read_input_token_cost': 7.5e-08,
    'input_cost_per_audio_token': 1.5e-06,
    'output_cost_per_reasoning_token': 7.5e-06,
    'max_output_tokens': 1048576,
    'max_tokens': 1048576,
}
for key, expected in hydrogen_fields.items():
    actual = hydrogen.get(key)
    if actual != expected:
        raise SystemExit(
            f'[pricing raw verify][错误] price_mismatch model=gemini-4-hydrogen key={key} '
            f'actual={actual} expected={expected}'
        )
if 'cache_creation_input_token_cost' in hydrogen:
    raise SystemExit(
        '[pricing raw verify][错误] price_mismatch model=gemini-4-hydrogen '
        'key=cache_creation_input_token_cost actual=present expected=absent'
    )
print('[pricing raw verify] model_ok=gemini-4-hydrogen ' + ' '.join(
    f'{key}={hydrogen.get(key)}' for key in hydrogen_fields
) + ' cache_creation_input_token_cost=absent')

minimax_models = {
    'MiniMax-M4': {
        'input_cost_per_token': 5e-06,
        'output_cost_per_token': 2e-05,
        'cache_read_input_token_cost': 3e-07,
        'max_input_tokens': 1000000,
    },
    'MiniMax-M3.1-Flash': {
        'input_cost_per_token': 1e-06,
        'output_cost_per_token': 4e-06,
        'cache_read_input_token_cost': 1e-07,
        'max_input_tokens': 1000000,
    },
    'MiniMax-M3': {
        'input_cost_per_token': 2.1e-06,
        'output_cost_per_token': 8.4e-06,
        'cache_read_input_token_cost': 4.2e-07,
        'max_input_tokens': 1000000,
        'long_context_input_token_threshold': 512001,
        'long_context_input_cost_multiplier': 2.0,
        'long_context_output_cost_multiplier': 2.0,
        'long_context_cache_read_cost_multiplier': 2.0,
        'session_long_context_price_mode': 'multiplier',
    },
}
for model, fields in minimax_models.items():
    card = data.get(model) or {}
    for key, expected in fields.items():
        actual = card.get(key)
        if actual != expected:
            raise SystemExit(
                f'[pricing raw verify][错误] price_mismatch model={model} key={key} '
                f'actual={actual} expected={expected}'
            )
    if 'cache_creation_input_token_cost' in card:
        raise SystemExit(
            f'[pricing raw verify][错误] price_mismatch model={model} '
            'key=cache_creation_input_token_cost actual=present expected=absent'
        )
    print('[pricing raw verify] model_ok=' + model + ' ' + ' '.join(
        f'{key}={card.get(key)}' for key in fields
    ) + ' cache_creation_input_token_cost=absent')

grok_models = {
    'grok-4.3': {
        'input_cost_per_token': 1.25e-06,
        'cache_read_input_token_cost': 2e-07,
        'output_cost_per_token': 2.5e-06,
        'input_cost_per_token_above_200k_tokens': 2.5e-06,
        'cache_read_input_token_cost_above_200k_tokens': 4e-07,
        'output_cost_per_token_above_200k_tokens': 5e-06,
        'max_input_tokens': 1000000,
    },
    'grok-4.5': {
        'input_cost_per_token': 2e-06,
        'cache_read_input_token_cost': 5e-07,
        'output_cost_per_token': 6e-06,
        'input_cost_per_token_above_200k_tokens': 4e-06,
        'cache_read_input_token_cost_above_200k_tokens': 1e-06,
        'output_cost_per_token_above_200k_tokens': 1.2e-05,
        'max_input_tokens': 500000,
    },
    'grok-4.6': {
        'input_cost_per_token': 2e-06,
        'cache_read_input_token_cost': 5e-07,
        'output_cost_per_token': 6e-06,
        'input_cost_per_token_above_200k_tokens': 4e-06,
        'cache_read_input_token_cost_above_200k_tokens': 1e-06,
        'output_cost_per_token_above_200k_tokens': 1.2e-05,
        'max_input_tokens': 500000,
    },
    'grok-4.7': {
        'input_cost_per_token': 2e-06,
        'cache_read_input_token_cost': 5e-07,
        'output_cost_per_token': 6e-06,
        'input_cost_per_token_above_200k_tokens': 4e-06,
        'cache_read_input_token_cost_above_200k_tokens': 1e-06,
        'output_cost_per_token_above_200k_tokens': 1.2e-05,
        'max_input_tokens': 500000,
    },
    'grok-4.7-build-fast': {
        'input_cost_per_token': 4e-06,
        'cache_read_input_token_cost': 1e-06,
        'output_cost_per_token': 1.2e-05,
        'input_cost_per_token_above_200k_tokens': 6e-06,
        'cache_read_input_token_cost_above_200k_tokens': 1.5e-06,
        'output_cost_per_token_above_200k_tokens': 1.8e-05,
        'long_context_input_token_threshold': 200000,
        'long_context_input_cost_multiplier': 1.5,
        'long_context_output_cost_multiplier': 1.5,
        'max_input_tokens': 500000,
    },
    'grok-4.20-beta': {
        'input_cost_per_token': 1.25e-06,
        'cache_read_input_token_cost': 2e-07,
        'output_cost_per_token': 2.5e-06,
        'input_cost_per_token_above_200k_tokens': 2.5e-06,
        'cache_read_input_token_cost_above_200k_tokens': 4e-07,
        'output_cost_per_token_above_200k_tokens': 5e-06,
        'max_input_tokens': 1000000,
    },
}
for model, expected_fields in grok_models.items():
    item = data.get(model)
    if not item:
        raise SystemExit(f'[pricing raw verify][错误] missing_model={model}')
    for key, expected in expected_fields.items():
        actual = item.get(key)
        if actual != expected:
            raise SystemExit(
                f'[pricing raw verify][错误] price_mismatch model={model} key={key} '
                f'actual={actual} expected={expected}'
            )
    print('[pricing raw verify] model_ok=' + model + ' ' + ' '.join(
        f'{key}={item.get(key)}' for key in expected_fields
    ))
PY

log "验证完成：文件级 raw URL 可下载，hash 一致，关键 Claude pricing 存在。"
