import { CaretDownIcon, CaretRightIcon, CheckIcon, CopyIcon } from "@phosphor-icons/react";
import { useMemo, useState } from "react";
import {
  type DiffFile,
  type DiffRow,
  diffStats,
  parseUnifiedDiff,
} from "./helpers.ts";
import { LangIcon } from "./LangIcon.tsx";
import { tokenClass, tokenizeLine } from "./syntax.ts";

export { type DiffFile, type DiffRow, diffStats, parseUnifiedDiff };

function HighlightedCodeLine({ text, langHint }: { text: string; langHint: string }) {
  const tokens = useMemo(() => tokenizeLine(text, langHint), [text, langHint]);
  if (tokens.length === 0) return <>{" "}</>;
  return (
    <>
      {tokens.map((tok, i) => {
        const cls = tokenClass(tok.kind);
        return cls ? (
          <span key={i} className={cls}>
            {tok.text}
          </span>
        ) : (
          tok.text
        );
      })}
    </>
  );
}

function DiffFileCard({
  file,
  fallbackLang,
}: {
  file: DiffFile;
  fallbackLang?: string;
}) {
  const [collapsed, setCollapsed] = useState(false);
  const [copied, setCopied] = useState(false);
  const langHint = file.path.includes(".") ? file.path : fallbackLang ?? "";

  const copyNewContent = () => {
    const out = file.rows
      .filter((r) => r.kind === "add" || r.kind === "ctx")
      .map((r) => r.content)
      .join("\n");
    void navigator.clipboard.writeText(out).then(() => {
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
    });
  };

  return (
    <div className="rounded-md border border-[var(--spock-hair)] bg-[var(--spock-code-bg)] overflow-hidden">
      <div className="h-8 px-2.5 border-b border-[var(--spock-hair)] bg-[var(--spock-paper)] flex items-center justify-between gap-2 text-xs font-mono">
        <button
          type="button"
          onClick={() => setCollapsed((v) => !v)}
          className="flex items-center gap-1.5 min-w-0 text-[var(--spock-ink)] hover:opacity-80 transition-opacity"
        >
          {collapsed ? (
            <CaretRightIcon size={12} className="text-[var(--spock-ink-3)] shrink-0" />
          ) : (
            <CaretDownIcon size={12} className="text-[var(--spock-ink-3)] shrink-0" />
          )}
          <LangIcon value={langHint} size={14} />
          <span className="font-medium truncate">{file.path}</span>
          {file.status === "added" && (
            <span className="px-1 py-[0.5px] rounded text-[9px] font-semibold bg-emerald-500/12 text-emerald-700 dark:text-emerald-300 border border-emerald-500/25 shrink-0">
              NEW
            </span>
          )}
          {file.status === "deleted" && (
            <span className="px-1 py-[0.5px] rounded text-[9px] font-semibold bg-rose-500/12 text-rose-700 dark:text-rose-300 border border-rose-500/25 shrink-0">
              DEL
            </span>
          )}
        </button>

        <div className="flex items-center gap-2 shrink-0 text-[11px]">
          {file.additions > 0 && (
            <span className="text-emerald-600 dark:text-emerald-400 font-semibold">
              +{file.additions}
            </span>
          )}
          {file.deletions > 0 && (
            <span className="text-rose-600 dark:text-rose-400 font-semibold">
              −{file.deletions}
            </span>
          )}
          <button
            type="button"
            onClick={copyNewContent}
            title="Copy patched lines"
            className="p-1 rounded text-[var(--spock-ink-3)] hover:text-[var(--spock-ink)] hover:bg-[var(--spock-sidebar-hover)] transition-colors"
          >
            {copied ? <CheckIcon size={12} className="text-emerald-600" /> : <CopyIcon size={12} />}
          </button>
        </div>
      </div>

      {!collapsed && (
        <div className="overflow-x-auto">
          <table className="w-full border-collapse font-mono text-[12px] leading-[1.55] spock-paint">
            <tbody>
              {file.rows.map((row, idx) => {
                if (row.kind === "hunk") {
                  return (
                    <tr
                      key={idx}
                      className="bg-[var(--spock-paper)] border-y border-[var(--spock-hair)] first:border-t-0 text-[11px]"
                    >
                      <td className="w-10 px-2 py-0.5 text-right select-none text-[var(--spock-code-ln)] border-r border-[var(--spock-hair)]">
                        ···
                      </td>
                      <td className="w-10 px-2 py-0.5 text-right select-none text-[var(--spock-code-ln)] border-r border-[var(--spock-hair)]">
                        ···
                      </td>
                      <td className="w-5 px-1 py-0.5 select-none" />
                      <td className="px-2 py-0.5 text-[var(--spock-teal)] whitespace-pre">
                        {row.content}
                      </td>
                    </tr>
                  );
                }

                if (row.kind === "meta") {
                  return (
                    <tr key={idx} className="text-[11px] text-[var(--spock-ink-3)]">
                      <td className="w-10 px-2 py-0.5 border-r border-[var(--spock-hair)]" />
                      <td className="w-10 px-2 py-0.5 border-r border-[var(--spock-hair)]" />
                      <td className="w-5 px-1 py-0.5" />
                      <td className="px-2 py-0.5 italic">{row.content}</td>
                    </tr>
                  );
                }

                const rowBg =
                  row.kind === "add"
                    ? "bg-emerald-500/10"
                    : row.kind === "del"
                      ? "bg-rose-500/10"
                      : "";
                const gutterBg =
                  row.kind === "add"
                    ? "bg-emerald-500/15 text-emerald-700 dark:text-emerald-300"
                    : row.kind === "del"
                      ? "bg-rose-500/15 text-rose-700 dark:text-rose-300"
                      : "bg-[var(--spock-code-gutter)] text-[var(--spock-code-ln)]";
                const signCls =
                  row.kind === "add"
                    ? "text-emerald-600 dark:text-emerald-400 font-semibold"
                    : row.kind === "del"
                      ? "text-rose-600 dark:text-rose-400 font-semibold"
                      : "text-transparent";

                return (
                  <tr key={idx} className={rowBg}>
                    <td
                      className={`w-10 px-2 py-0 text-right select-none text-[11px] border-r border-[var(--spock-hair)] ${gutterBg}`}
                    >
                      {row.oldLine ?? ""}
                    </td>
                    <td
                      className={`w-10 px-2 py-0 text-right select-none text-[11px] border-r border-[var(--spock-hair)] ${gutterBg}`}
                    >
                      {row.newLine ?? ""}
                    </td>
                    <td className={`w-5 px-1.5 py-0 text-center select-none ${signCls}`}>
                      {row.kind === "add" ? "+" : row.kind === "del" ? "−" : " "}
                    </td>
                    <td className="px-2 py-0 whitespace-pre">
                      <HighlightedCodeLine text={row.content} langHint={langHint} />
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
}

export function DiffViewer({
  patch,
  fallbackLang,
  emptyLabel = "Empty patch",
}: {
  patch: string;
  fallbackLang?: string;
  emptyLabel?: string;
}) {
  const files = useMemo(() => parseUnifiedDiff(patch), [patch]);

  if (files.length === 0) {
    if (patch.trim()) {
      return (
        <pre className="p-3 rounded-md border border-[var(--spock-hair)] bg-[var(--spock-code-bg)] text-xs font-mono whitespace-pre-wrap overflow-x-auto">
          {patch}
        </pre>
      );
    }
    return (
      <div className="py-8 text-center text-xs font-mono text-[var(--spock-ink-3)]">
        {emptyLabel}
      </div>
    );
  }

  return (
    <div className="space-y-3">
      {files.map((file, idx) => (
        <DiffFileCard key={`${file.path}-${idx}`} file={file} fallbackLang={fallbackLang} />
      ))}
    </div>
  );
}
