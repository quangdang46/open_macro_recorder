TYPE TEXT : a :: b
TYPE TEXT : lead :: mid :: trail
TYPE TEXT : a{#crlf#} :: b{#crlf#}c
SET CLIPBOARD : raw :: sep : 0
SET CLIPBOARD : a{#crlf#}b :: c : 1 : prompt :: text
IF CLIPBOARD EQUALS : x :: y : 1 : 1
IF MESSAGE : hello :: world
MESSAGE BOX : box :: text{#crlf#}end
RUN CSHARP : var s = "a :: b";{#crlf#}return s;
WAIT FOR : title :: here : appear : 0 : 0
WAIT FOR : t{#crlf#}x : disappear : 100 : 1
CLOSE WINDOW : cap :: ion : 0
SWITCH TO WINDOW : win :: dow : 1
IF WINDOW EXISTS : w{#crlf#} :: x : 0
MOVE WINDOW : cap : 0 : 0 : 0 : 0 : 100 : 50
MOVE WINDOW : cap : 0 : -1 : -10 : -20 : -5 : -5
MOVE WINDOW : cap : 0 : 1 : 2147483640 : 0 : 100 : 50
MOVE WINDOW : cap : 0 : 2 : -2147483648 : 0 : -1 : -1
MOVE WINDOW : cap : 0 : 3 : 0 : 0 : 0 : 0
MOVE WINDOW : cap : 0 : 99 : 1 : 2 : 3 : 4
MOVE WINDOW : cap : 0 : -1 : 1 : 2 : 3 : 4
FIND PIXEL : FF0000 : 0 : 1 : -10 : -20 : -5 : -1
FIND PIXEL : FF0000 : 0 : 1 : 2147483640 : 0 : 2147483647 : 50
REPEAT : 5
REPEAT : 5 : 1
REPEAT : 5 : 0 : 1
REPEAT : 5 : 1 : 1 : prompt :: text
REPEAT : 5 : 1 : 1 : p : 1 : 9
REPEAT : 5 : 0 : 0 : p : 0 : 0
REPEAT : -3 : 1 : 1 : neg
Mouse : 1 : 2 : 999 : 0 : 0 : 0
Mouse : 1 : 2 : -3 : 0 : 0 : 0
Mouse : 1 : 2 : 526 : 0 : 0 : 0
Mouse : R5 : 6 : RightClick : 0 : 0 : 10
DELAY : -0
INCREMENT CLIPBOARD : +42
SHUTDOWN : 2
IF ITERATION EQUALS : 7 : 1
