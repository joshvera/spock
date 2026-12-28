; Generated from editors/tree-sitter-spock/queries; edit the source there.
; Spock highlights, in nvim-treesitter's capture names.
;
; No two patterns give one node different captures, so the result is the same whether an
; editor lets the first matching pattern win (Helix, the tree-sitter CLI) or the last
; (Neovim). Names follow Spock's conventions: CONSTANTS, Constructors and Types are
; capitalized, everything else is lower case.

; Comments

[
  (line_comment)
  (block_comment)
] @comment

; Keywords

"use" @keyword.import

(use_declaration
  "as" @keyword.import)

[
  "fn"
  "action"
] @keyword.function

(actor_hook
  kind: [
    "init"
    "done"
    "loop"
  ] @keyword.function)

[
  "struct"
  "actor"
  "trait"
  "type"
  "impl"
] @keyword.type

[
  "const"
  "model"
  "spec"
  "let"
  "require"
  "send"
  "send_all"
  "refines"
  "via"
  "hiding"
] @keyword

[
  "if"
  "else"
  "match"
  "receive"
] @keyword.conditional

"for" @keyword.repeat

; Quantifiers, choice and membership.
[
  "all"
  "exists"
  "exists_var"
  "forall_var"
  "choose"
  "any"
  "in"
  "random"
] @keyword.operator

; Literals

[
  (integer_literal)
  (fixed_width_literal)
  (negative_literal)
] @number

(boolean_literal) @boolean

[
  (self)
  (self_parameter)
] @variable.builtin

[
  (hole)
  (wildcard_pattern)
  (remaining_field_pattern)
] @character.special

; Types

((type_identifier) @type.builtin
  (#any-of? @type.builtin
    "Bool" "Int" "Nat" "Set" "Map" "Seq" "Option" "Temporal" "Fairness" "Self"
    "i8" "i16" "i32" "i64" "u8" "u16" "u32" "u64"))

((type_identifier) @type
  (#not-any-of? @type
    "Bool" "Int" "Nat" "Set" "Map" "Seq" "Option" "Temporal" "Fairness" "Self"
    "i8" "i16" "i32" "i64" "u8" "u16" "u32" "u64"))

(scoped_type_identifier
  path: (identifier) @type
  (#match? @type "^[A-Z]"))

(scoped_type_identifier
  path: (identifier) @module
  (#match? @module "^[a-z_]"))

(scoped_type_identifier
  name: (identifier) @type)

; Declarations

(function_declaration
  name: (identifier) @function)

(action_declaration
  name: (identifier) @function)

(actor_action_declaration
  name: (identifier) @function)

(constructor_declaration
  name: (identifier) @constructor)

(receive_arm
  name: (identifier) @constructor)

(constant_identifier) @constant

(parameter
  name: (identifier) @variable.parameter)

(receive_parameter
  name: (identifier) @variable.parameter)

(named_argument
  name: (identifier) @variable.parameter)

(field_declaration
  name: (field_identifier) @variable.member)

(field_initializer
  field: (field_identifier) @variable.member)

(field_pattern
  name: (field_identifier) @variable.member)

(field_expression
  field: (field_identifier) @variable.member)

(method_call_expression
  method: (field_identifier) @function.method.call)

; Modules, models and specs

(module_path
  (identifier) @module)

(use_declaration
  alias: (identifier) @module)

(spec_declaration
  name: (identifier) @module)

(model_declaration
  name: (identifier) @module)

(model_base
  name: (identifier) @module)

(atom_list
  (identifier) @constant)

(spec_entry
  spec: (identifier) @module)

(refinement
  spec: (identifier) @module)

(refinement
  map: (identifier) @function)

; A model's or a spec's setting: `init = State::init;`.
(setting
  name: (identifier) @property)

; Paths: `State::init`, `Pc::Read`, `q::N`.

(scoped_identifier
  path: (identifier) @type
  (#match? @type "^[A-Z]"))

(scoped_identifier
  path: (identifier) @module
  (#match? @module "^[a-z_]"))

(scoped_identifier
  name: (identifier) @constant
  (#match? @constant "^[A-Z][A-Z0-9_]*$"))

(scoped_identifier
  name: (identifier) @constructor
  (#match? @constructor "^[A-Z]")
  (#not-match? @constructor "^[A-Z][A-Z0-9_]*$")
  (#not-any-of? @constructor "Some" "None"))

(scoped_identifier
  name: (identifier) @function
  (#match? @function "^[a-z_]"))

; Calls

(call_expression
  function: (identifier) @function.builtin
  (#any-of? @function.builtin
    "always" "eventually" "leads_to" "guarantees" "after" "weakly_fair" "strongly_fair" "enabled"
    "steps_to" "maps" "one_of" "possibly" "possibly_fair" "inevitably" "within" "once"
    "historically" "previously" "weak_previously" "prev_distinct" "since" "almost_surely"))

(call_expression
  function: (identifier) @function.call
  (#match? @function.call "^[a-z_]")
  (#not-any-of? @function.call
    "always" "eventually" "leads_to" "guarantees" "after" "weakly_fair" "strongly_fair" "enabled"
    "steps_to" "maps" "one_of" "possibly" "possibly_fair" "inevitably" "within" "once"
    "historically" "previously" "weak_previously" "prev_distinct" "since" "almost_surely"))

(call_expression
  function: (identifier) @constructor
  (#match? @constructor "^[A-Z]")
  (#not-any-of? @constructor "Some" "None"))

(struct_pattern
  type: (identifier) @constructor
  (#not-any-of? @constructor "Some" "None"))

((identifier) @constant.builtin
  (#any-of? @constant.builtin "Some" "None"))

; Names in expressions and patterns: CONSTANTS, Constructors and variables.

([
  (binary_expression (identifier) @constant)
  (range_expression (identifier) @constant)
  (unary_expression (identifier) @constant)
  (field_expression value: (identifier) @constant)
  (method_call_expression receiver: (identifier) @constant)
  (index_expression (identifier) @constant)
  (arguments (identifier) @constant)
  (named_argument value: (identifier) @constant)
  (parenthesized_expression (identifier) @constant)
  (tuple_expression (identifier) @constant)
  (sequence_expression (identifier) @constant)
  (set_expression (identifier) @constant)
  (map_entry (identifier) @constant)
  (set_comprehension (identifier) @constant)
  (map_comprehension (identifier) @constant)
  (block (identifier) @constant)
  (base_field_initializer (identifier) @constant)
  (field_initializer value: (identifier) @constant)
  (closure_expression body: (identifier) @constant)
  (if_expression condition: (identifier) @constant)
  (match_expression value: (identifier) @constant)
  (match_arm (identifier) @constant)
  (receive_arm guard: (identifier) @constant)
  (receive_arm value: (identifier) @constant)
  (any_arms (identifier) @constant)
  (binder (identifier) @constant)
  (random_expression domain: (identifier) @constant)
  (let_statement (identifier) @constant)
  (require_statement (identifier) @constant)
  (require_let_statement (identifier) @constant)
  (send_statement (identifier) @constant)
  (send_all_statement (identifier) @constant)
  (setting value: (identifier) @constant)
  (const_declaration value: (identifier) @constant)
  (const_entry value: (identifier) @constant)
  (const_given value: (identifier) @constant)
  (range_type (identifier) @constant)
  (tuple_pattern (identifier) @constant)
  (or_pattern (identifier) @constant)
  (tuple_struct_pattern (identifier) @constant)
  (field_pattern pattern: (identifier) @constant)
]
  (#match? @constant "^[A-Z][A-Z0-9_]*$")
  (#not-any-of? @constant "Some" "None"))

([
  (binary_expression (identifier) @constructor)
  (range_expression (identifier) @constructor)
  (unary_expression (identifier) @constructor)
  (field_expression value: (identifier) @constructor)
  (method_call_expression receiver: (identifier) @constructor)
  (index_expression (identifier) @constructor)
  (arguments (identifier) @constructor)
  (named_argument value: (identifier) @constructor)
  (parenthesized_expression (identifier) @constructor)
  (tuple_expression (identifier) @constructor)
  (sequence_expression (identifier) @constructor)
  (set_expression (identifier) @constructor)
  (map_entry (identifier) @constructor)
  (set_comprehension (identifier) @constructor)
  (map_comprehension (identifier) @constructor)
  (block (identifier) @constructor)
  (base_field_initializer (identifier) @constructor)
  (field_initializer value: (identifier) @constructor)
  (closure_expression body: (identifier) @constructor)
  (if_expression condition: (identifier) @constructor)
  (match_expression value: (identifier) @constructor)
  (match_arm (identifier) @constructor)
  (receive_arm guard: (identifier) @constructor)
  (receive_arm value: (identifier) @constructor)
  (any_arms (identifier) @constructor)
  (binder (identifier) @constructor)
  (random_expression domain: (identifier) @constructor)
  (let_statement (identifier) @constructor)
  (require_statement (identifier) @constructor)
  (require_let_statement (identifier) @constructor)
  (send_statement (identifier) @constructor)
  (send_all_statement (identifier) @constructor)
  (setting value: (identifier) @constructor)
  (const_declaration value: (identifier) @constructor)
  (const_entry value: (identifier) @constructor)
  (const_given value: (identifier) @constructor)
  (range_type (identifier) @constructor)
  (tuple_pattern (identifier) @constructor)
  (or_pattern (identifier) @constructor)
  (tuple_struct_pattern (identifier) @constructor)
  (field_pattern pattern: (identifier) @constructor)
]
  (#match? @constructor "^[A-Z]")
  (#not-match? @constructor "^[A-Z][A-Z0-9_]*$")
  (#not-any-of? @constructor "Some" "None"))

([
  (binary_expression (identifier) @variable)
  (range_expression (identifier) @variable)
  (unary_expression (identifier) @variable)
  (field_expression value: (identifier) @variable)
  (method_call_expression receiver: (identifier) @variable)
  (index_expression (identifier) @variable)
  (arguments (identifier) @variable)
  (named_argument value: (identifier) @variable)
  (parenthesized_expression (identifier) @variable)
  (tuple_expression (identifier) @variable)
  (sequence_expression (identifier) @variable)
  (set_expression (identifier) @variable)
  (map_entry (identifier) @variable)
  (set_comprehension (identifier) @variable)
  (map_comprehension (identifier) @variable)
  (block (identifier) @variable)
  (base_field_initializer (identifier) @variable)
  (field_initializer value: (identifier) @variable)
  (closure_expression body: (identifier) @variable)
  (if_expression condition: (identifier) @variable)
  (match_expression value: (identifier) @variable)
  (match_arm (identifier) @variable)
  (receive_arm guard: (identifier) @variable)
  (receive_arm value: (identifier) @variable)
  (any_arms (identifier) @variable)
  (binder (identifier) @variable)
  (random_expression (identifier) @variable)
  (let_statement (identifier) @variable)
  (require_statement (identifier) @variable)
  (require_let_statement (identifier) @variable)
  (send_statement (identifier) @variable)
  (send_all_statement (identifier) @variable)
  (setting value: (identifier) @variable)
  (const_declaration value: (identifier) @variable)
  (const_entry value: (identifier) @variable)
  (const_given value: (identifier) @variable)
  (range_type (identifier) @variable)
  (tuple_pattern (identifier) @variable)
  (or_pattern (identifier) @variable)
  (tuple_struct_pattern (identifier) @variable)
  (field_pattern pattern: (identifier) @variable)
]
  (#match? @variable "^[a-z_]"))

; Operators

(binary_expression
  operator: _ @operator
  (#not-eq? @operator "in"))

(unary_expression
  operator: _ @operator)

(self_address_expression
  "&" @operator)

(range_expression
  operator: _ @operator)

(range_type
  operator: _ @operator)

(or_pattern
  "|" @operator)

(model_base
  ".." @operator)

(base_field_initializer
  ".." @operator)

[
  "="
  "->"
  "=>"
] @operator

; Punctuation

[
  "("
  ")"
  "["
  "]"
  "{"
  "}"
] @punctuation.bracket

(type_arguments
  [
    "<"
    ">"
  ] @punctuation.bracket)

(closure_parameters
  "|" @punctuation.bracket)

(variant_list
  "|" @punctuation.delimiter)

(module_path
  "/" @punctuation.delimiter)

[
  ","
  ";"
  ":"
  "::"
  "."
] @punctuation.delimiter
