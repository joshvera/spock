; Generated from editors/tree-sitter-spock/queries; edit the source there.
; Neovim indentation (nvim-treesitter's @indent captures).

[
  (use_givens)
  (field_declaration_list)
  (ordered_field_declaration_list)
  (declaration_list)
  (actor_body)
  (spec_body)
  (model_body)
  (atom_list)
  (block)
  (match_block)
  (receive_block)
  (any_arms)
  (field_initializer_list)
  (set_expression)
  (map_expression)
  (set_comprehension)
  (map_comprehension)
  (sequence_expression)
  (tuple_expression)
  (parenthesized_expression)
  (arguments)
  (parameters)
  (closure_parameters)
  (type_arguments)
  (tuple_type)
  (refines_entry)
  (hiding_clause)
] @indent.begin

; Variants after `type T =`, and values that continue on the next line.
[
  (type_declaration)
  (setting)
  (let_statement)
  (require_statement)
  (send_statement)
  (send_all_statement)
  (const_declaration)
] @indent.begin

[
  "}"
  ")"
  "]"
  ">"
] @indent.branch @indent.end

(block_comment) @indent.auto

(line_comment) @indent.ignore
