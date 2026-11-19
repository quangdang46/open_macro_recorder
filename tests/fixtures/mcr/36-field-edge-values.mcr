GOTO : target : extra1 : extra2
PLAY MACRO : child.mcr : extra
IF FILE EXISTS : foo.txt : extra
OPEN WEBSITE : http://example.com/?a=b;c : extra
TYPE ENVIRONMENT : A=B;C : tail
MOVE WINDOW : Cap : 0 : 0 : 10 : 20 : 30 : 40 : 50 : 60
IF PIXEL COLOR EQUALS : 10 : 20 : 255 : 1 : extra
REPEAT : 5 : 0 : 0 :  : 0 : 0 : extra1 : extra2
TYPE TEXT : key=value;pair
TYPE DATE : yyyy=MM;dd HH
TYPE ENVIRONMENT : PATH=foo;bar
SET CLIPBOARD : a=b;c : 0 : p
RUN CSHARP : int x = 1; // y=z
IF MESSAGE : equals=and;semi
COMMENT : tab	comment = x;y
DELAY :  42
Mouse :  10 : 20 : Click
TYPE DATE :  spaced
OPEN FILE :  spaced name.exe  : args
WAIT FOR USER :  88 : 3 : 0 : 5000
GOTO :  spaced label
TYPE TEXT : tab	here
RUN CSHARP : int	x=1;
FIND IMAGE : Qk1GAAAAAAAAADYAAAAoAAAAAgAAAAIAAAABABgAAAAAABAAAAAAAAAAAAAAAAAAAAAAAAAAAAD/AAD/AAD/AAD/AAAAAA== : 0 : 80 : 10;20;30;40
IF IMAGE : Qk1GAAAAAAAAADYAAAAoAAAAAgAAAAIAAAABABgAAAAAABAAAAAAAAAAAAAAAAAAAAAAAAAAAAD/AAD/AAD/AAD/AAAAAA== : 0 : 90 : 0 : 5;5;5;5
