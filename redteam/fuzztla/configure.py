"""configure.py CONFIG ENTRIES [MAX_CPUS]: set a fresh corpus's config.toml for a Spock campaign.

With MAX_CPUS, every checker's workers are capped at it: `fuzztla run --max-cpus` refuses a
config whose workers exceed the limit, and init sizes them from the machine's cores."""
import re, sys

path, entries = sys.argv[1], sys.argv[2]
max_cpus = int(sys.argv[3]) if len(sys.argv) > 3 and sys.argv[3] else None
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
if max_cpus:
    for table in ("workflow.tlc", "workflow.tlcn", "workflow.apalache", "workflow.generic"):
        m = re.search(r"(?m)^\[" + re.escape(table) + r"\]\s*$", text)
        body = text[m.end():] if m else ""
        w = re.search(r"(?m)^workers\s*=\s*(\d+)", re.split(r"(?m)^\[", body, maxsplit=1)[0])
        if not w or int(w.group(1)) > max_cpus:
            text = set_key(text, table, "workers", str(max_cpus))
open(path, "w").write(text)
print(text)
