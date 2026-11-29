WAIT FOR : Partial : appear : 5000
WAIT FOR PROCESS : partial.exe : disappear : 3000
WAIT FOR : RegexOnly : appear : notanint : 1
CLOSE WINDOW : SoloTitle
SWITCH TO WINDOW : SoloSwitch
IF WINDOW EXISTS : SoloExists
IF WINDOW IN FOCUS : SoloFocus
IF PROCESS EXISTS : solo.exe
