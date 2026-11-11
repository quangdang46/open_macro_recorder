TYPE TEXT : hello world
TYPE TEXT : line one{#crlf#}line two
TYPE TEXT : spaced :: colon text
TYPE TEXT : mixed{#crlf#}a :: b{#crlf#}c
TYPE DATE : MM/dd/yyyy hh:mm:ss
TYPE DATE : yyyy-MM-dd
TYPE ENVIRONMENT : PATH
TYPE ENVIRONMENT : USERPROFILE
SET CLIPBOARD : clipboard contents : 0 : Please enter the text to store in clipboard:
SET CLIPBOARD : prompt me : 1 : Enter value here
SET CLIPBOARD : empty prompt flag : 0 : 
SET CLIPBOARD : multiline{#crlf#}clip :: text : 0 : note
IF CLIPBOARD EQUALS : expected : 0 : 0
IF CLIPBOARD EQUALS : needle : 0 : 1
IF CLIPBOARD EQUALS : 100 : 1 : 2
IF CLIPBOARD EQUALS :   : 0 : 3
INCREMENT CLIPBOARD : 1
INCREMENT CLIPBOARD : -5
INCREMENT CLIPBOARD : 100
CLEAR CLIPBOARD
PASTE
WAIT FOR CURSOR
