TYPE TEXT : before
TYPE TEXT : after :: colon{#crlf#}and newline
TYPE TEXT : triple :: :: colon{#crlf#}{#crlf#}double newline
MESSAGE BOX : box{#crlf#}line :: sep
IF MESSAGE : q{#crlf#}a :: b
SET CLIPBOARD : clip{#crlf#}x :: y : 0 : 
IF CLIPBOARD EQUALS : t{#crlf#}u :: v : 0 : 0
TYPE TEXT : trailing separator stripped :
TYPE TEXT : double colon no space ::x
TYPE TEXT : {#crlf#}
TYPE TEXT :  ::  
SET CLIPBOARD :  :: leading and trailing  ::  : 0 : p
