COMMENT : daily sales report - fill the sheet, save a dated copy, email-ready
DELAY : 400
OPEN FILE : C:\Reports\daily-sales.xlsx :  : 0
WAIT FOR PROCESS : excel.exe : appear : 10000 : 0
WAIT FOR : daily-sales.xlsx - Excel : appear : 8000 : 0
500 : Mouse : 320 : 180 : Click : 0 : 0 : 0
300 : Keyboard : ControlLeft : KeyDown
300 : Keyboard : A : KeyPress
300 : Keyboard : ControlLeft : KeyUp
250 : TYPE TEXT : DATE :
500 : Keyboard : Tab : KeyPress
DELAY : 100
TYPE DATE : dd/MM/yyyy
700 : Mouse : 320 : 320 : Click : 0 : 0 : 0
REPEAT : 12 : 0 : 0 :  : 0 : 0
TYPE TEXT : 100
250 : Keyboard : Tab : KeyPress
TYPE TEXT : East
250 : Keyboard : Tab : KeyPress
TYPE TEXT : 2500
300 : Keyboard : Return : KeyPress
DELAY : 150
IF ITERATION EQUALS : 12 : 0
TYPE TEXT : regional total
ENDIF
ENDREPEAT
400 : Mouse : 120 : 40 : Click : 0 : 0 : 0
DELAY : 250
300 : Keyboard : ControlLeft : KeyDown
300 : Keyboard : S : KeyPress
300 : Keyboard : ControlLeft : KeyUp
WAIT FOR : Save As : appear : 3000 : 0
500 : TYPE TEXT : C:\Reports\archive\sales-
TYPE DATE : yyyyMMdd
200 : Keyboard : Return : KeyPress
DELAY : 500
IF FILE EXISTS : C:\Reports\archive\sales-*.xlsx : 0
MESSAGE BOX : Daily report saved to the archive folder.
ENDIF
800 : Keyboard : ControlLeft : KeyDown
800 : Keyboard : W : KeyPress
800 : Keyboard : ControlLeft : KeyUp
