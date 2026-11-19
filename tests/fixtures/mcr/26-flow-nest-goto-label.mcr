LABEL : retry_outer
COMMENT : goto-driven retry loop guarded by IF ITERATION
SET CLIPBOARD : attempt counter seed
IF CLIPBOARD EQUALS : done : 0 : 0
GOTO : finish
ENDIF
INCREMENT CLIPBOARD : 1
REPEAT : 3 : 0 : 0 :  : 0 : 0
IF ITERATION EQUALS : 3 : 0
GOTO : retry_outer
ENDIF
ENDREPEAT
LABEL : retry inner
REPEAT : 2 : 0 : 0 :  : 0 : 0
GOTO : retry inner
ENDREPEAT
LABEL : finish
BREAKPOINT
LABEL : spaced label target
DELAY : 50
GOTO : spaced label target
