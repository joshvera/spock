# Spock for VS Code

Syntax highlighting and file support for the Spock model-checking language.
Opening `*.spock` selects **Spock**; comments and bracket pairing work with VS Code's
built-in commands. Your theme supplies the colors.

## Run locally

From the Spock repository root, open a separate extension-development window:

```sh
code --extensionDevelopmentPath="$PWD/editors/vscode-spock" path/to/model.spock
```

If the file is already open with a different language, use **Change Language Mode →
Spock**. No extension JavaScript, checker subprocess or network service is started by
this integration.

The grammar supports Spock's keywords, types, model fields, function declarations,
temporal calls, decimal and fixed-width integers, line comments and nested block
comments. It does not inherit Rust syntax: Spock has no quoted strings or hexadecimal
literals.

This extension is not published to the Marketplace yet. It does not supply diagnostics,
completion, formatting or a language server. For grammar changes, see the shared
instructions in [editors/README.md](../README.md).
