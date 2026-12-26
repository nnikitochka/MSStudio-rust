[
  (string)
  (raw_string)
  (ansi_c_string)
  (translated_string)
  (heredoc_start)
  (heredoc_body)
  (heredoc_end)
  (regex)
] @string

(command_name (word) @command)
(function_definition name: (word) @command)

[
  (variable_name)
  (special_variable_name)
] @variable
(simple_expansion "$" @variable)
(expansion "${" @variable "}" @variable)

[
  (number)
  (file_descriptor)
  (word)
] @literal

[
  "case" "do" "done" "elif" "else" "esac" "fi" "for" "function"
  "if" "in" "select" "then" "until" "while"
  "declare" "export" "local" "readonly" "typeset" "unset" "unsetenv"
  "!" "&&" "||"
] @keyword

(comment) @comment

[
  (test_operator)
  "|" "|&" "&"
  "=" "==" "!=" "=~" "+" "-" "*" "/" "%" "**" "++" "--"
  "<" ">" "<=" ">=" "<<" ">>" "<<<" "<<-" "<&" ">&" "&>" "&>>" ">|"
  "$(" "$((" "$[" "<(" ">("
] @operator

[
  "(" ")" "((" "))" "[" "]" "[[" "]]" "{" "}" ";" ";;" ";&" ";;&" ","
] @punctuation
