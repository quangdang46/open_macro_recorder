BREAKPOINT
ENDIF
ELSE
ENDREPEAT
EXIT LOOP
PAUSE PLAYBACK
PASTE
CLEAR CLIPBOARD
WAIT FOR CURSOR
TYPE TEXT : hi
GOTO : lbl
WAIT FOR : t : appear
WAIT FOR : t : disappear : 5 : 0
Mouse : 1 : 2 : Click
Mouse : 1 : 2 : Wheel : 10
LABEL : x
COMMENT : y
DELAY : 5
DELAY : -3
SET CLIPBOARD : a :: b
RUN CSHARP : int x = 1;
REPEAT : 3 : 0 : 0 : p : 0 : 0
IF WINDOW EXISTS : w : 0
