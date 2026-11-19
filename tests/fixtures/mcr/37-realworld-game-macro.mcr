COMMENT : grind macro - farm mobs in a fixed spot, escape if a rare spawns
DELAY : 2000
OPEN FILE : C:\Games\ExampleGame\game.exe :  : 0
WAIT FOR PROCESS : game.exe : appear : 15000 : 0
WAIT FOR : ExampleGame : appear : 10000 : 0
IF WINDOW IN FOCUS : ExampleGame : 0
MOVE WINDOW : ExampleGame : 0 : 0 : 100 : 50 : 1024 : 768
ENDIF
REPEAT : 200 : 0 : 0 :  : 0 : 30
Mouse : 512 : 384 : Click : 0 : 0 : 0
DELAY : 800 : 1 : 1200
Mouse : 700 : 300 : Click : 0 : 0 : 0
DELAY : 600
IF PIXEL COLOR EQUALS : 960 : 540 : 16711680 : 0
IF ITERATION EQUALS : 1 : 0
MESSAGE BOX : Rare mob detected - check the screen.
ENDIF
ENDIF
IF ITERATION EQUALS : 50 : 0
400 : Keyboard : Escape : KeyPress
DELAY : 300
IF WINDOW EXISTS : *loot* : 1
Mouse : 600 : 400 : Click : 0 : 0 : 0
ENDIF
ENDIF
ENDREPEAT
WAIT FOR USER : 81 : 3 : 0 : 30000
DELAY : 500
CLOSE WINDOW : ExampleGame : 0
