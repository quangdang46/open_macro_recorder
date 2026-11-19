SET CLIPBOARD : plain clipboard text : 0 : 
SET CLIPBOARD : multi{#crlf#}line{#crlf#}clipboard : 1 : prompt 
SET CLIPBOARD : {#crlf#} : 0 : p
SET CLIPBOARD : unicode 🚀 = equals	chars : 0 : 
IF CLIPBOARD EQUALS : clip :: board{#crlf#}text : 0 : 0
RUN CSHARP : var s = "a :: b";{#crlf#}var t = "x{#crlf#}y";{#crlf#}// done
RUN CSHARP : //  🚀 comment :: survives{#crlf#}int x = 1; // { braces }
RUN CSHARP : System.Console.WriteLine("héllo = world");
