; Generated from editors/tree-sitter-spock/queries; edit the source there.
; TODO, FIXME and the like in comments, for editors with a `comment` parser.
([
  (line_comment)
  (block_comment)
] @injection.content
  (#set! injection.language "comment"))
