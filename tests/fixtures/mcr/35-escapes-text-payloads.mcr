TYPE TEXT : plain = equals {braces} here
TYPE TEXT : multi{#crlf#}line{#crlf#}{#crlf#}breaks
TYPE TEXT : colon :: escaped :: pairs
TYPE TEXT : a ::: b triple colon is not an escape
TYPE TEXT : nested {{#crlf#}} braces
TYPE TEXT : almost {#crlf#x} and {#almost#} and {}
TYPE TEXT : héllo wörld  한국어 🚀✅ emoji
TYPE TEXT : tab	col1	col2 with	literal	tabs
TYPE TEXT :  leading double space
TYPE TEXT : trailing spaces   
MESSAGE BOX : dialog{#crlf#}second line :: with colon = equals
IF MESSAGE : q{#crlf#}a :: b :: c
IF CLIPBOARD EQUALS : expected :: value{#crlf#}here : 0 : 0
IF CLIPBOARD EQUALS : unicode  🚀 : 1 : 1
