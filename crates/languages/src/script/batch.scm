(comment) @comment
[(string) (quoted_assignment_value) (caret_quoted_assignment_value) (for_set_literal)] @string
(command_name) @command
[(variable_name) (variable_reference) (for_variable)] @variable
(label) @label
[(integer) (argument_value) (assignment_literal)] @literal
(set_keyword) @keyword
[(comparison_op) (redirect_op) (fd_redirect) (command_option) (set_option) (if_option)
  "|" "||" "&&" "&" "="] @operator
["(" ")" "[" "]" "," ";" "@"] @punctuation
