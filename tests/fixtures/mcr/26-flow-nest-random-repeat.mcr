REPEAT : 0 : 0 : 0 :  : 1 : 10
TYPE TEXT : randomized count body
ENDREPEAT
REPEAT : 7 : 1 : 0 : How many rounds should we play? : 0 : 0
MESSAGE BOX : prompted repeat
ENDREPEAT
REPEAT : 0 : 0 : 1 :  : 1 : 3
INCREMENT CLIPBOARD : 1
ENDREPEAT
REPEAT : 5 : 0 : 0 : six field form drops the random flag : 1
ENDREPEAT
REPEAT : 0 : 0 : 0 :  : 0 : -1
IF ITERATION EQUALS : 1 : 0
EXIT LOOP
ENDIF
ENDREPEAT
50 : REPEAT : 4 : 0 : 0 :  : 0 : 0
BREAKPOINT
ENDREPEAT
REPEAT : 2 : 0 : 0 :  : 0 : 100
REPEAT : 3 : 0 : 0 :  : 1 : 7
IF ITERATION EQUALS : 3 : 1
MESSAGE BOX : nested random inner hit
ENDIF
ENDREPEAT
ENDREPEAT
