"""configure.py CONFIG ENTRIES: set a fresh corpus's config.toml for a Spock campaign."""
import re, sys

path, entries = sys.argv[1], sys.argv[2]
text = open(path).read()

def set_key(text, table, key, value):
    # Replace `key = ...` inside [table], or add it at the table's top.
    m = re.search(r"(?m)^\[" + re.escape(table) + r"\]\s*$", text)
    if not m:
        return text.rstrip() + f"\n\n[{table}]\n{key} = {value}\n"
    start = m.end()
    nxt = re.search(r"(?m)^\[", text[start:])
    end = start + nxt.start() if nxt else len(text)
    body = text[start:end]
    if re.search(r"(?m)^" + re.escape(key) + r"\s*=", body):
        body = re.sub(r"(?m)^" + re.escape(key) + r"\s*=.*$", f"{key} = {value}", body)
    else:
        body = f"\n{key} = {value}" + body
    return text[:start] + body + text[end:]

text = set_key(text, "workflow", "checkers", '["tlc", "generic"]')
text = set_key(text, "workflow", "max_entries", entries)
text = set_key(text, "workflow.generic", "max_heap_mb", "0")
text = set_key(text, "workflow.generic", "timeout_sec", "60")
open(path, "w").write(text)
print(text)
