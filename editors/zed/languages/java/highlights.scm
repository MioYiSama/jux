; Variables and identifiers
(identifier) @variable
(this) @variable
(super) @function

; Methods
(method_declaration
  name: (identifier) @function)

(method_invocation
  name: (identifier) @function)

; Parameters
(formal_parameter
  name: (identifier) @variable.parameter)

(spread_parameter
  (variable_declarator
    name: (identifier) @variable.parameter))

(catch_formal_parameter
  name: (identifier) @variable.parameter)

(inferred_parameters
  (identifier) @variable.parameter)

(lambda_expression
  parameters: (identifier) @variable.parameter)

; Operators
[
  "+"
  "-"
  "++"
  "--"
  "*"
  "/"
  "%"
  "&"
  "|"
  "^"
  "~"
  "<<"
  ">>"
  ">>>"
  "&&"
  "||"
  "!"
  "=="
  "!="
  "<"
  "<="
  ">"
  ">="
  "="
  "+="
  "-="
  "*="
  "/="
  "%="
  "&="
  "|="
  "^="
  "->"
  "::"
] @operator

; Types and declarations
(class_declaration
  name: (identifier) @type)

(interface_declaration
  name: (identifier) @type)

(record_declaration
  name: (identifier) @type)

(annotation_type_declaration
  name: (identifier) @attribute)

(enum_declaration
  name: (identifier) @enum)

(enum_constant
  name: (identifier) @constant)

(constructor_declaration
  name: (identifier) @constructor)

(type_identifier) @type

((type_identifier) @type
  (#eq? @type "var"))

(object_creation_expression
  type: (type_identifier) @constructor)

((method_invocation
  object: (identifier) @type)
  (#match? @type "^[A-Z]"))

((method_reference
  .
  (identifier) @type)
  (#match? @type "^[A-Z]"))

((field_access
  object: (identifier) @type)
  (#match? @type "^[A-Z]"))

(scoped_identifier
  (identifier) @type
  (#match? @type "^[A-Z]"))

; Fields and properties
(field_declaration
  declarator: (variable_declarator
    name: (identifier) @property))

(field_access
  field: (identifier) @property)

; Primitive types
[
  (boolean_type)
  (integral_type)
  (floating_point_type)
  (void_type)
] @type.builtin

; Constants
((identifier) @constant
  (#match? @constant "^[A-Z_$][A-Z\\d_$]*$"))

; Annotations
(annotation
  "@" @punctuation.special
  name: (identifier) @attribute)

(marker_annotation
  "@" @punctuation.special
  name: (identifier) @attribute)

; Literals
(string_literal) @string
(escape_sequence) @string.escape
(character_literal) @string

[
  (hex_integer_literal)
  (decimal_integer_literal)
  (octal_integer_literal)
  (binary_integer_literal)
  (decimal_floating_point_literal)
  (hex_floating_point_literal)
] @number

[
  (true)
  (false)
] @boolean

(null_literal) @constant.builtin

; Keywords
[
  "abstract"
  "assert"
  "class"
  "default"
  "enum"
  "extends"
  "final"
  "implements"
  "instanceof"
  "interface"
  "@interface"
  "native"
  "new"
  "non-sealed"
  "open"
  "permits"
  "private"
  "protected"
  "public"
  "record"
  "sealed"
  "static"
  "strictfp"
  "synchronized"
  "to"
  "transient"
  "volatile"
  "with"
] @keyword

; Control flow
[
  "if"
  "else"
  "switch"
  "case"
  "when"
  "for"
  "while"
  "do"
  "continue"
  "break"
  "return"
  "yield"
] @keyword

(ternary_expression
  [
    "?"
    ":"
  ] @operator)

; Exceptions
[
  "throw"
  "throws"
  "try"
  "catch"
  "finally"
] @keyword

; Modules, packages and imports
[
  "exports"
  "import"
  "module"
  "opens"
  "package"
  "provides"
  "requires"
  "uses"
] @keyword

; Labels
(labeled_statement
  (identifier) @label)

; Punctuation
[
  ";"
  "."
  "..."
  ","
] @punctuation.delimiter

[
  "{"
  "}"
  "["
  "]"
  "("
  ")"
] @punctuation.bracket

(type_arguments
  [
    "<"
    ">"
  ] @punctuation.bracket)

(type_parameters
  [
    "<"
    ">"
  ] @punctuation.bracket)

; Comments
[
  (line_comment)
  (block_comment)
] @comment

((block_comment) @comment.doc
  (#match? @comment.doc "^\\/\\*\\*"))
