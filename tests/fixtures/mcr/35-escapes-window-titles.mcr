WAIT FOR : Doc :: Report - final : appear : 5000 : 0
WAIT FOR : {#crlf#}literal{#crlf#}title : disappear : 0 : 1
CLOSE WINDOW : Untitled :: - Notepad :: 2 : 0
SWITCH TO WINDOW :  :: タイトル ::  : 1
IF WINDOW EXISTS : {#crlf#}not{#crlf#}unescaped : 0
IF WINDOW IN FOCUS : a :: b :: c : 1
IF PROCESS EXISTS : proc :: name : 1
WAIT FOR PROCESS : chrome :: helper : appear : 1000 : 0
MOVE WINDOW : Win :: Title : 1 : 2 : 10 : 20 : 300 : 200
