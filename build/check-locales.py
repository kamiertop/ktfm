"""校验界面词典和快捷键注册表，使用 Python 标准库即可运行。"""
import json
import re
from pathlib import Path

GUI = Path(__file__).resolve().parents[1] / "crates/gui"


def unique(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"重复的翻译键 {key}")
        result[key] = value
    return result


def catalog(language):
    path = GUI / "locales" / f"{language}.json"
    data = json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique)
    result = {}
    for group, entries in data.items():
        for name, text in entries.items():
            key = f"{group}.{name}"
            if not isinstance(text, str) or not text.strip():
                raise ValueError(f"{language} 缺少文案 {key}")
            result[key] = set(re.findall(r"%\{(\w+)\}", text))
    return result


en, zh = catalog("en"), catalog("zh-CN")
errors = []
for key in sorted(en.keys() | zh.keys()):
    if en.get(key) != zh.get(key):
        errors.append(f"{key}: en={en.get(key)}, zh-CN={zh.get(key)}")

# 即使两个词典同时漏掉某个键，也要在发布前发现。
for source in (GUI / "src").rglob("*.rs"):
    code = source.read_text(encoding="utf-8")
    keys = set(re.findall(r'\b(?:tr!|tr_count!|i18n::input)\(\s*"([^"]+)"', code))
    keys.update(re.findall(r'tr_count!\(\s*"[^"]+",\s*"([^"]+)"', code))
    if source.name == "keymap.rs":
        fields = re.findall(r',\s*(\w+),\s*ShortcutGroup::\w+,\s*ShortcutScope::', code)
        keys.update(f"command.{field}" for field in fields)
    for key in sorted(keys - en.keys()):
        errors.append(f"{source.name} 使用了未定义的翻译键 {key}")
if errors:
    raise SystemExit("\n".join(errors))
print(f"中英文词典校验通过，共 {len(en)} 条")
