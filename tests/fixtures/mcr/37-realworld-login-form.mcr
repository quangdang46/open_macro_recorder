COMMENT : log in to the company portal and open the timesheet page
DELAY : 500
OPEN WEBSITE : https://portal.example.com/login
WAIT FOR : Login - Example Portal : appear : 8000 : 0
600 : Mouse : 512 : 340 : Click : 0 : 0 : 0
450 : TYPE TEXT : jdoe
350 : Keyboard : Tab : KeyPress
DELAY : 120
TYPE TEXT : Tr0ub4dor&3
500 : Keyboard : Return : KeyPress
WAIT FOR : Dashboard - Example Portal : appear : 10000 : 0
IF WINDOW EXISTS : Dashboard - Example Portal : 0
700 : Mouse : 880 : 60 : Click : 0 : 0 : 0
DELAY : 300
TYPE TEXT : timesheet
400 : Keyboard : Return : KeyPress
WAIT FOR : Timesheet - Example Portal : appear : 6000 : 0
ELSE
MESSAGE BOX : Login did not reach the dashboard. Check credentials.
ENDIF
IF WINDOW EXISTS : *Portal* : 1
SWITCH TO WINDOW : Timesheet - Example Portal : 0
ENDIF
