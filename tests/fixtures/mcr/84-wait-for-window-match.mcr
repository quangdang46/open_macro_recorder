COMMENT : WAIT FOR window-caption match forms: regex vs plain, :: escapes (84-wait-for-window-match)
WAIT FOR : Notepad : appear : 0 : 0
WAIT FOR : Untitled - Notepad : appear : 250 : 0
WAIT FOR : .*notepad.* : appear : 250 : 1
WAIT FOR : ^calc\.exe$ : disappear : 250 : 1
WAIT FOR : [A-Z].* - Document : appear : 250 : 1
WAIT FOR : My Doc :: Title : appear : 250 : 0
WAIT FOR : a :: b :: c : disappear : 250 : 0
WAIT FOR : *wild?card* : appear : 100 : 0
WAIT FOR : RegexThatNeverCompiles[ : disappear : 100 : 1
WAIT FOR : MissingTail : appear
100 : WAIT FOR : Delayed Window : appear : 500 : 1
