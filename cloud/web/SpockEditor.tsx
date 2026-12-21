import { useMemo, useRef } from "react";
import type { WasmDiagnostic } from "./useSpockWasm.ts";

const SPOCK_KEYWORDS = new Set([
  "type",
  "trait",
  "struct",
  "impl",
  "action",
  "spec",
  "fn",
  "model",
  "const",
  "use",
  "let",
  "require",
  "any",
  "all",
  "exists",
  "choose",
  "as",
  "in",
  "if",
  "else",
  "match",
  "for",
  "self",
  "Self",
  "true",
  "false",
  "test",
  "invariant",
  "invariants",
  "property",
  "properties",
  "init",
  "next",
  "deadlock",
  "eventually",
  "always",
  "leads_to",
  "fair",
  "weak_fair",
  "strong_fair",
  "view",
  "symmetry",
  "assert",
  "assume",
  "mod",
  "pub",
  "return",
]);

const BUILTIN_TYPES = new Set([
  "Int",
  "Nat",
  "Bool",
  "Str",
  "String",
  "Set",
  "Map",
  "Seq",
  "Option",
  "Result",
  "Bag",
]);

interface Token {
  cls: string;
  text: string;
}

const TOKEN_RE =
  /(\/\/.*$)|("(?:[^"\\]|\\.)*")|(\b\d+(?:\.\.=?\d+)?\b)|(\b[A-Za-z_][A-Za-z0-9_]*\b)|(=>|->|\.\.|::|==|!=|<=|>=|&&|\|\|)/gm;

function tokenizeLine(line: string): Token[] {
  const out: Token[] = [];
  let last = 0;
  TOKEN_RE.lastIndex = 0;
  let m: RegExpExecArray | null;
  while ((m = TOKEN_RE.exec(line)) !== null) {
    if (m.index > last) {
      out.push({ cls: "", text: line.slice(last, m.index) });
    }
    const text = m[0];
    if (m[1]) {
      out.push({ cls: "sp-c", text });
    } else if (m[2]) {
      out.push({ cls: "sp-s", text });
    } else if (m[3]) {
      out.push({ cls: "sp-n", text });
    } else if (m[4]) {
      if (SPOCK_KEYWORDS.has(text)) {
        out.push({ cls: "sp-k", text });
      } else if (BUILTIN_TYPES.has(text) || /^[A-Z][A-Za-z0-9_]*$/.test(text)) {
        out.push({ cls: "sp-t", text });
      } else {
        out.push({ cls: "", text });
      }
    } else if (m[5]) {
      out.push({ cls: "sp-o", text });
    } else {
      out.push({ cls: "", text });
    }
    last = m.index + text.length;
  }
  if (last < line.length) {
    out.push({ cls: "", text: line.slice(last) });
  }
  return out;
}

export function SpockEditor({
  value,
  onChange,
  diagnostics,
}: {
  value: string;
  onChange: (next: string) => void;
  diagnostics: WasmDiagnostic[];
}) {
  const taRef = useRef<HTMLTextAreaElement | null>(null);
  const preRef = useRef<HTMLPreElement | null>(null);
  const gutterRef = useRef<HTMLDivElement | null>(null);

  const errorLines = useMemo(() => {
    const s = new Set<number>();
    for (const d of diagnostics) {
      if (d.line > 0) s.add(d.line);
    }
    return s;
  }, [diagnostics]);

  const lines = useMemo(() => value.split("\n"), [value]);
  const highlighted = useMemo(() => lines.map((line) => tokenizeLine(line)), [lines]);

  const syncScroll = () => {
    const ta = taRef.current;
    if (!ta) return;
    if (preRef.current) {
      preRef.current.scrollTop = ta.scrollTop;
      preRef.current.scrollLeft = ta.scrollLeft;
    }
    if (gutterRef.current) {
      gutterRef.current.scrollTop = ta.scrollTop;
    }
  };

  const handleKeyDown = (ev: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (ev.key === "Tab") {
      ev.preventDefault();
      const ta = ev.currentTarget;
      const start = ta.selectionStart;
      const end = ta.selectionEnd;
      const next = value.slice(0, start) + "    " + value.slice(end);
      onChange(next);
      requestAnimationFrame(() => {
        ta.selectionStart = ta.selectionEnd = start + 4;
      });
    }
  };

  return (
    <div className="spock-editor flex-1 min-h-[260px] lg:min-h-0 flex overflow-hidden bg-[var(--spock-code-bg)] border-b lg:border-b-0 lg:border-r border-[var(--spock-code-border)]">
      {/* Line numbers gutter */}
      <div
        ref={gutterRef}
        aria-hidden="true"
        className="spock-gutter select-none overflow-hidden py-3 pl-2.5 pr-2.5 text-right font-mono text-xs leading-[1.55] bg-[var(--spock-code-gutter)] border-r border-[var(--spock-code-border)] shrink-0"
      >
        {lines.map((_, idx) => {
          const ln = idx + 1;
          const hasErr = errorLines.has(ln);
          return (
            <div
              key={ln}
              className={hasErr ? "text-rose-600 dark:text-rose-400 font-semibold" : "text-[var(--spock-code-ln)]"}
            >
              {ln}
            </div>
          );
        })}
      </div>

      {/* Layered highlight backdrop + transparent editable textarea */}
      <div className="relative flex-1 min-w-0 overflow-hidden">
        <pre
          ref={preRef}
          aria-hidden="true"
          className="spock-paint pointer-events-none m-0 p-3 font-mono text-xs leading-[1.55] whitespace-pre overflow-hidden absolute inset-0"
        >
          {highlighted.map((toks, idx) => {
            const hasErr = errorLines.has(idx + 1);
            return (
              <div key={idx} className={hasErr ? "sp-err-line" : undefined}>
                {toks.length === 0 ? (
                  " "
                ) : (
                  toks.map((t, j) =>
                    t.cls ? (
                      <span key={j} className={t.cls}>
                        {t.text}
                      </span>
                    ) : (
                      <span key={j}>{t.text}</span>
                    ),
                  )
                )}
              </div>
            );
          })}
        </pre>

        <textarea
          ref={taRef}
          aria-label="Spock specification editor"
          value={value}
          onChange={(e) => onChange(e.target.value)}
          onScroll={syncScroll}
          onKeyDown={handleKeyDown}
          spellCheck={false}
          autoCapitalize="off"
          autoComplete="off"
          autoCorrect="off"
          className="spock-ta absolute inset-0 w-full h-full m-0 p-3 font-mono text-xs leading-[1.55] whitespace-pre overflow-auto resize-none bg-transparent text-transparent caret-[var(--spock-teal)] focus:outline-none"
        />
      </div>
    </div>
  );
}
