export type TokenKind = "k" | "c" | "s" | "n" | "t" | "o" | "plain";

export interface SyntaxToken {
  readonly kind: TokenKind;
  readonly text: string;
}

const LANG_KEYWORDS: Record<string, Set<string>> = {
  python: new Set([
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del",
    "elif", "else", "except", "False", "finally", "for", "from", "global", "if", "import",
    "in", "is", "lambda", "None", "nonlocal", "not", "or", "pass", "raise", "return",
    "True", "try", "while", "with", "yield", "match", "case", "self", "cls",
  ]),
  rust: new Set([
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum",
    "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod",
    "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super",
    "trait", "true", "type", "unsafe", "use", "where", "while",
  ]),
  go: new Set([
    "break", "case", "chan", "const", "continue", "default", "defer", "else", "fallthrough",
    "for", "func", "go", "goto", "if", "import", "interface", "map", "package", "range",
    "return", "select", "struct", "switch", "type", "var", "true", "false", "nil",
  ]),
  ruby: new Set([
    "BEGIN", "END", "alias", "and", "begin", "break", "case", "class", "def", "defined?",
    "do", "else", "elsif", "end", "ensure", "false", "for", "if", "in", "module", "next",
    "nil", "not", "or", "redo", "rescue", "retry", "return", "self", "super", "then",
    "true", "undef", "unless", "until", "when", "while", "yield", "require", "require_relative",
  ]),
  js: new Set([
    "async", "await", "break", "case", "catch", "class", "const", "continue", "debugger",
    "default", "delete", "do", "else", "export", "extends", "false", "finally", "for",
    "from", "function", "if", "import", "in", "instanceof", "let", "new", "null", "of",
    "return", "static", "super", "switch", "this", "throw", "true", "try", "typeof",
    "undefined", "var", "void", "while", "with", "yield", "interface", "type", "readonly",
    "enum", "as", "implements", "private", "public", "protected",
  ]),
  c: new Set([
    "auto", "break", "case", "char", "const", "continue", "default", "do", "double", "else",
    "enum", "extern", "float", "for", "goto", "if", "inline", "int", "long", "register",
    "return", "short", "signed", "sizeof", "static", "struct", "switch", "typedef", "union",
    "unsigned", "void", "volatile", "while", "bool", "true", "false", "NULL", "nullptr",
    "class", "namespace", "template", "typename", "virtual", "override", "using", "public",
    "private", "protected",
  ]),
  spock: new Set([
    "action", "actor", "all", "always", "and", "any", "as", "assert", "choose", "const", "deadlock",
    "done", "else", "enabled", "enum", "eventually", "exists", "fair", "false", "faults", "fn", "for", "if",
    "impl", "import", "in", "init", "invariants", "leads_to", "let", "liveness", "loop", "mailbox", "match",
    "model", "mod", "next", "not", "or", "property", "prove", "pub", "receive", "require", "return",
    "self", "Self", "send", "send_all", "spec", "strong_fair", "struct", "symmetry", "test", "then", "trait", "true",
    "type", "unchanged", "use", "var", "view", "weak_fair", "where",
  ]),
  sh: new Set([
    "if", "then", "else", "elif", "fi", "for", "in", "do", "done", "while", "case", "esac",
    "function", "export", "local", "return", "exit", "set", "cd", "git", "pytest", "cargo",
    "python3", "python", "go", "ruby", "npm", "curl", "spock",
  ]),
};

export function normalizeSyntaxLang(hint?: string | null): string {
  if (!hint) return "plain";
  const h = hint.trim().toLowerCase();
  const ext = h.includes(".") ? h.slice(h.lastIndexOf(".") + 1) : h;
  switch (ext) {
    case "py":
    case "pyi":
    case "python":
    case "cpython":
      return "python";
    case "rs":
    case "rust":
      return "rust";
    case "go":
    case "golang":
      return "go";
    case "rb":
    case "ruby":
      return "ruby";
    case "js":
    case "mjs":
    case "cjs":
    case "jsx":
    case "ts":
    case "tsx":
    case "javascript":
    case "typescript":
    case "json":
      return "js";
    case "c":
    case "h":
    case "cc":
    case "cpp":
    case "hpp":
    case "cxx":
      return "c";
    case "spock":
      return "spock";
    case "sh":
    case "bash":
    case "zsh":
    case "shell":
      return "sh";
    default:
      return "plain";
  }
}

function hashCommentLang(lang: string): boolean {
  return lang === "python" || lang === "ruby" || lang === "sh";
}

function slashCommentLang(lang: string): boolean {
  return lang === "rust" || lang === "go" || lang === "js" || lang === "c" || lang === "spock";
}

export function tokenizeLine(line: string, langHint?: string | null): SyntaxToken[] {
  const lang = normalizeSyntaxLang(langHint);
  if (lang === "plain" || !line) {
    return line ? [{ kind: "plain", text: line }] : [];
  }
  const kw = LANG_KEYWORDS[lang];
  const tokens: SyntaxToken[] = [];
  const push = (kind: TokenKind, text: string) => {
    if (!text) return;
    const prev = tokens[tokens.length - 1];
    if (prev && prev.kind === kind) {
      tokens[tokens.length - 1] = { kind, text: prev.text + text };
    } else {
      tokens.push({ kind, text });
    }
  };

  let i = 0;
  const n = line.length;
  while (i < n) {
    const ch = line[i];

    // Comments
    if (hashCommentLang(lang) && ch === "#") {
      push("c", line.slice(i));
      break;
    }
    if (slashCommentLang(lang) && ch === "/" && line[i + 1] === "/") {
      push("c", line.slice(i));
      break;
    }
    if (slashCommentLang(lang) && ch === "/" && line[i + 1] === "*") {
      const end = line.indexOf("*/", i + 2);
      if (end === -1) {
        push("c", line.slice(i));
        break;
      }
      push("c", line.slice(i, end + 2));
      i = end + 2;
      continue;
    }

    // Python / Rust raw or byte string prefix + quotes
    if (
      (ch === '"' || ch === "'" || (lang === "js" && ch === "`")) ||
      (lang === "python" && (ch === "r" || ch === "b" || ch === "f" || ch === "u") && (line[i + 1] === '"' || line[i + 1] === "'"))
    ) {
      let start = i;
      if (ch !== '"' && ch !== "'" && ch !== "`") i++;
      const quote = line[i];
      const triple = line.slice(i, i + 3) === quote.repeat(3);
      i += triple ? 3 : 1;
      while (i < n) {
        if (line[i] === "\\" && !triple) {
          i += 2;
          continue;
        }
        if (triple && line.slice(i, i + 3) === quote.repeat(3)) {
          i += 3;
          break;
        }
        if (!triple && line[i] === quote) {
          i += 1;
          break;
        }
        i += 1;
      }
      push("s", line.slice(start, i));
      continue;
    }

    // Numbers
    if (/[0-9]/.test(ch) && (i === 0 || !/[A-Za-z0-9_]/.test(line[i - 1]))) {
      let j = i + 1;
      while (j < n && /[0-9a-fA-FxXoObB_.]/.test(line[j])) j++;
      push("n", line.slice(i, j));
      i = j;
      continue;
    }

    // Identifiers, keywords, PascalCase types
    if (/[A-Za-z_@]/.test(ch)) {
      let j = i + 1;
      while (j < n && /[A-Za-z0-9_?]/.test(line[j])) j++;
      const word = line.slice(i, j);
      if (ch === "@") {
        push("t", word);
      } else if (kw?.has(word)) {
        push("k", word);
      } else if (/^[A-Z][A-Za-z0-9_]*$/.test(word) && word.length > 1) {
        push("t", word);
      } else {
        push("plain", word);
      }
      i = j;
      continue;
    }

    // Operators / punctuation
    if (/[=<>!+\-*/%&|^~?:]/.test(ch)) {
      push("o", ch);
      i++;
      continue;
    }

    push("plain", ch);
    i++;
  }

  return tokens;
}

export function tokenClass(kind: TokenKind): string | undefined {
  switch (kind) {
    case "k":
      return "sp-k";
    case "c":
      return "sp-c";
    case "s":
      return "sp-s";
    case "n":
      return "sp-n";
    case "t":
      return "sp-t";
    case "o":
      return "sp-o";
    default:
      return undefined;
  }
}
