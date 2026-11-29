TYPE TEXT : plain
TYPE TEXT : a{#crlf#}b
TYPE TEXT : a :: b
TYPE TEXT : a{#crlf#} :: b
TYPE TEXT : {#crlf
TYPE TEXT : {#CRLF#}
TYPE TEXT : {#crlf##}
TYPE TEXT : {{#crlf#}}
TYPE TEXT : {#crlf#}{#crlf#}
TYPE TEXT : {
TYPE TEXT : }
TYPE TEXT :  ::
TYPE TEXT : :: 
TYPE TEXT : a  ::  b
TYPE TEXT : a ::  b
TYPE TEXT : a  :: b
TYPE TEXT : {#crlf#} :: {#crlf#}
WAIT FOR : a{#crlf#}b : appear : 0 : 0
WAIT FOR : a :: b : appear : 0 : 0
CLOSE WINDOW : t{#crlf#}x :: y : 0
RUN CSHARP : int x = 1;{#crlf#}return x;
RUN CSHARP : a :: b{#crlf#}c
SET CLIPBOARD : a :: b : 1 : prompt
SET CLIPBOARD : a{#crlf#}b :: c : 0
LABEL : a{#crlf#}b :: c
COMMENT : a{#crlf#}b :: c
GOTO : a{#crlf#}b
GOTO : a :: b
LABEL : a : b
GOTO : a : b
IF MESSAGE : m{#crlf#} :: n
TYPE TEXT : x{#crlf#}
TYPE TEXT : {#crlf#}y
