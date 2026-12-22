; Generated from editors/tree-sitter-spock/queries; edit the source there.
; Scopes and local definitions for Neovim's locals.
;
; Spock resolves a bare name in a pattern to a constructor when one has that name, and
; binds it otherwise (RFD0001, Names). Constructors are capitalized by convention, so only
; lower-case names in patterns are taken for bindings.

[
  (function_declaration)
  (action_declaration)
  (actor_hook)
  (actor_action_declaration)
  (block)
  (closure_expression)
  (quantifier_expression)
  (any_expression)
  (random_expression)
  (set_comprehension)
  (map_comprehension)
  (match_arm)
  (receive_arm)
  (refinement)
] @local.scope

(parameter
  name: (identifier) @local.definition.parameter)

(receive_parameter
  name: (identifier) @local.definition.parameter)

(random_expression
  name: (identifier) @local.definition.var)

([
  (let_statement pattern: (identifier) @local.definition.var)
  (require_let_statement pattern: (identifier) @local.definition.var)
  (binder pattern: (identifier) @local.definition.var)
  (match_arm pattern: (identifier) @local.definition.var)
  (tuple_pattern (identifier) @local.definition.var)
  (or_pattern (identifier) @local.definition.var)
  (tuple_struct_pattern (identifier) @local.definition.var)
  (field_pattern pattern: (identifier) @local.definition.var)
]
  (#match? @local.definition.var "^[a-z_]"))

; `S { f, .. }` binds `f`.
(field_pattern
  name: (field_identifier) @local.definition.var
  !pattern)

(identifier) @local.reference
