LABEL : start
COMMENT : this is a comment
COMMENT : comment with :: escaped-looking text and {#crlf#} literal
GOTO : start
LABEL : loop_begin
DELAY : 100
IF MESSAGE : repeat?
ELSE
GOTO : done
ENDIF
GOTO : loop_begin
LABEL : done
COMMENT : end of macro
LABEL :no_space_after_keyword
COMMENT:no_space_after_keyword
GOTO :no_space_after_keyword
