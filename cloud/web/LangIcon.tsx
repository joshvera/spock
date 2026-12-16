import {
  type SimpleIcon,
  siAstro,
  siC,
  siClojure,
  siCplusplus,
  siCss,
  siDart,
  siDocker,
  siElixir,
  siErlang,
  siGleam,
  siGnubash,
  siGo,
  siHaskell,
  siHtml5,
  siJavascript,
  siKotlin,
  siLua,
  siNixos,
  siOcaml,
  siPerl,
  siPhp,
  siPython,
  siReact,
  siRuby,
  siRust,
  siScala,
  siSolidity,
  siSvelte,
  siSwift,
  siTerraform,
  siTypescript,
  siVuedotjs,
  siWebassembly,
  siZig,
} from "simple-icons";

interface LangMeta {
  id: string;
  label: string;
  icon?: SimpleIcon;
}

export function detectLanguage(raw?: string | null): LangMeta | null {
  if (!raw) return null;
  const v = raw.trim().toLowerCase();
  if (!v) return null;
  if (v === "spock" || v.endsWith(".spock")) return { id: "spock", label: "Spock" };
  if (v === "python" || v === "py" || v === "cpython" || v === "pytest" || v.endsWith(".py")) {
    return { id: "python", label: "Python", icon: siPython };
  }
  if (v === "rust" || v === "rs" || v === "cargo" || v.endsWith(".rs")) {
    return { id: "rust", label: "Rust", icon: siRust };
  }
  if (v === "go" || v === "golang" || v.endsWith(".go")) {
    return { id: "go", label: "Go", icon: siGo };
  }
  if (v === "ruby" || v === "rb" || v === "cruby" || v.endsWith(".rb")) {
    return { id: "ruby", label: "Ruby", icon: siRuby };
  }
  if (
    v === "js" ||
    v === "javascript" ||
    v === "node" ||
    v === "nodejs" ||
    v === "starlingmonkey" ||
    v === "quickjs" ||
    v.endsWith(".js") ||
    v.endsWith(".mjs")
  ) {
    return { id: "js", label: "JavaScript", icon: siJavascript };
  }
  if (v === "ts" || v === "typescript" || v.endsWith(".ts") || v.endsWith(".tsx")) {
    return { id: "ts", label: "TypeScript", icon: siTypescript };
  }
  if (v === "erlang" || v === "erl" || v === "beam" || v === "atomvm" || v.endsWith(".erl")) {
    return { id: "erlang", label: "Erlang", icon: siErlang };
  }
  if (v === "elixir" || v === "ex" || v.endsWith(".ex") || v.endsWith(".exs")) {
    return { id: "elixir", label: "Elixir", icon: siElixir };
  }
  if (v === "ocaml" || v === "ml" || v.endsWith(".ml") || v.endsWith(".mli")) {
    return { id: "ocaml", label: "OCaml", icon: siOcaml };
  }
  if (v === "gleam" || v.endsWith(".gleam")) {
    return { id: "gleam", label: "Gleam", icon: siGleam };
  }
  if (v === "wasm" || v === "wasi" || v === "webassembly" || v.endsWith(".wasm") || v.endsWith(".wat")) {
    return { id: "wasm", label: "WebAssembly", icon: siWebassembly };
  }
  if (v === "cpp" || v === "c++" || v.endsWith(".cpp") || v.endsWith(".cc") || v.endsWith(".hpp")) {
    return { id: "cpp", label: "C++", icon: siCplusplus };
  }
  if (v === "c" || v.endsWith(".c") || v.endsWith(".h")) {
    return { id: "c", label: "C", icon: siC };
  }
  if (v === "zig" || v.endsWith(".zig")) {
    return { id: "zig", label: "Zig", icon: siZig };
  }
  if (v === "swift" || v.endsWith(".swift")) {
    return { id: "swift", label: "Swift", icon: siSwift };
  }
  if (v === "kotlin" || v.endsWith(".kt")) {
    return { id: "kotlin", label: "Kotlin", icon: siKotlin };
  }
  if (v === "haskell" || v.endsWith(".hs")) {
    return { id: "haskell", label: "Haskell", icon: siHaskell };
  }
  if (v === "lua" || v.endsWith(".lua")) {
    return { id: "lua", label: "Lua", icon: siLua };
  }
  if (v === "nix" || v.endsWith(".nix")) {
    return { id: "nix", label: "Nix", icon: siNixos };
  }
  if (v === "php" || v.endsWith(".php")) {
    return { id: "php", label: "PHP", icon: siPhp };
  }
  if (v === "shell" || v === "sh" || v === "bash" || v.endsWith(".sh")) {
    return { id: "shell", label: "Shell", icon: siGnubash };
  }
  if (v === "dart" || v.endsWith(".dart")) {
    return { id: "dart", label: "Dart", icon: siDart };
  }
  if (v === "scala" || v.endsWith(".scala")) {
    return { id: "scala", label: "Scala", icon: siScala };
  }
  if (v === "clojure" || v.endsWith(".clj")) {
    return { id: "clojure", label: "Clojure", icon: siClojure };
  }
  if (v === "perl" || v.endsWith(".pl")) {
    return { id: "perl", label: "Perl", icon: siPerl };
  }
  if (v === "html" || v === "html5" || v.endsWith(".html")) {
    return { id: "html", label: "HTML", icon: siHtml5 };
  }
  if (v === "css" || v.endsWith(".css")) {
    return { id: "css", label: "CSS", icon: siCss };
  }
  if (v === "svelte" || v.endsWith(".svelte")) {
    return { id: "svelte", label: "Svelte", icon: siSvelte };
  }
  if (v === "react" || v === "jsx") {
    return { id: "react", label: "React", icon: siReact };
  }
  if (v === "vue" || v.endsWith(".vue")) {
    return { id: "vue", label: "Vue", icon: siVuedotjs };
  }
  if (v === "astro" || v.endsWith(".astro")) {
    return { id: "astro", label: "Astro", icon: siAstro };
  }
  if (v === "dockerfile" || v === "docker") {
    return { id: "docker", label: "Docker", icon: siDocker };
  }
  if (v === "hcl" || v === "terraform" || v.endsWith(".tf")) {
    return { id: "terraform", label: "Terraform", icon: siTerraform };
  }
  if (v === "solidity" || v.endsWith(".sol")) {
    return { id: "solidity", label: "Solidity", icon: siSolidity };
  }
  return null;
}

export function LangIcon({
  value,
  size = 14,
  className = "",
}: {
  value?: string | null;
  size?: number;
  className?: string;
}) {
  const meta = detectLanguage(value);
  if (!meta) {
    if (!value) return null;
    return (
      <span className={`font-mono text-[10px] text-[var(--spock-ink-3)] ${className}`}>
        {value}
      </span>
    );
  }

  const wrapClass = `inline-flex items-center justify-center shrink-0 ${className}`;

  if (meta.id === "spock") {
    return (
      <span className={wrapClass} title={meta.label} aria-label={meta.label}>
        <img
          src="/spock.svg"
          width={size}
          height={size}
          alt={meta.label}
          className="block shrink-0"
        />
      </span>
    );
  }

  if (!meta.icon) return null;
  const fill = meta.icon.hex === "000000" ? "currentColor" : `#${meta.icon.hex}`;
  return (
    <span className={wrapClass} title={meta.label} aria-label={meta.label}>
      <svg width={size} height={size} viewBox="0 0 24 24" fill={fill} aria-hidden="true">
        <path d={meta.icon.path} />
      </svg>
    </span>
  );
}
