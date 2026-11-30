COMMENT : Non-"1" flag discriminants across every `== "1"` parse site (86-non1-flag-values)
DELAY : 50 : yes : 10
DELAY : 50 : 2 : 10
REPEAT : 2 : yes : 2 : prompt : yes : 10
ENDREPEAT
SET CLIPBOARD : t : yes : p2
IF CLIPBOARD EQUALS : t : yes : yes
WAIT FOR USER : 65 : 3 : yes : 50
IF WINDOW EXISTS : cap : yes
IF WINDOW IN FOCUS : cap : 2
IF PROCESS EXISTS : proc : -1
CLOSE WINDOW : cap : yes
SWITCH TO WINDOW : cap : 2
MOVE WINDOW : cap : yes : 0 : 0 : 0 : 10 : 10
IF ITERATION EQUALS : 1 : yes
ENDIF
Mouse : 1 : 2 : Click : yes : 3 : -4
Mouse : 1 : 2 : Move : 0 : 2 : 5
OPEN FILE : app : arg : yes
FIND PIXEL : 255 : yes : 2 : 0 : 0 : 10 : 10
IF PIXEL FOUND : 255 : 2 : yes : 0 : 0 : 10 : 10
IF PIXEL COLOR EQUALS : 1 : 2 : 255 : 2
FIND IMAGE : Qk1GAAAAAAAAADYAAAAoAAAAAgAAAAIAAAABABgAAAAAABAAAAAAAAAAAAAAAAAAAAAAAAAAAAD/AAD/AAD/AAD/AAAAAA== : yes : 90 : 0;0;10;10
IF IMAGE : Qk1GAAAAAAAAADYAAAAoAAAAAgAAAAIAAAABABgAAAAAABAAAAAAAAAAAAAAAAAAAAAAAAAAAAD/AAD/AAD/AAD/AAAAAA== : 2 : 90 : yes : 0;0;10;10
WAIT FOR : cap : appear : 0 : 2
