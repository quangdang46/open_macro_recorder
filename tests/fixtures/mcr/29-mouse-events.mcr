COMMENT : every named MouseEventCodes member, one per line
Mouse : 100 : 200 : LeftButtonDown : 0 : 0 : 0
Mouse : 101 : 201 : LeftButtonUp : 0 : 0 : 0
Mouse : 102 : 202 : RightButtonDown : 0 : 0 : 0
Mouse : 103 : 203 : RightButtonUp : 0 : 0 : 0
Mouse : 104 : 204 : MiddleButtonDown : 0 : 0 : 0
Mouse : 105 : 205 : MiddleButtonUp : 0 : 0 : 0
Mouse : 106 : 206 : Move : 0 : 0 : 0
Mouse : 107 : 207 : Click : 0 : 0 : 0
Mouse : 108 : 208 : RightClick : 0 : 0 : 0
Mouse : 109 : 209 : Wheel : -1 : 0 : 0
Mouse : 110 : 210 : HorizontalWheel : 0 : 0 : 0
COMMENT : numeric event names go through Enum.Parse discriminants (MouseEventCodes.cs)
Mouse : 111 : 211 : 512 : 0 : 0 : 0
Mouse : 112 : 212 : 513 : 0 : 0 : 0
Mouse : 113 : 213 : 514 : 0 : 0 : 0
Mouse : 114 : 214 : 516 : 0 : 0 : 0
Mouse : 115 : 215 : 517 : 0 : 0 : 0
Mouse : 116 : 216 : 519 : 0 : 0 : 0
Mouse : 117 : 217 : 520 : 0 : 0 : 0
Mouse : 118 : 218 : 522 : 2 : 0 : 0
Mouse : 119 : 219 : 526 : 0 : 0 : 0
Mouse : 120 : 220 : -1 : 0 : 0
Mouse : 121 : 221 : -2 : 0 : 0
COMMENT : 523/524 are WM_XBUTTON1/2 message codes - undefined enum members -> Other(n)
Mouse : 122 : 222 : 523 : 0 : 0 : 0
Mouse : 123 : 223 : 524 : 0 : 0 : 0
Mouse : 124 : 224 : 999 : 0 : 0 : 0
COMMENT : unknown names hit the ArgumentException arm -> LeftButtonDown
Mouse : 125 : 225 : XButton1 : 0 : 0 : 0
Mouse : 126 : 226 : XButton2 : 0 : 0 : 0
Mouse : 127 : 227 : Other : 0 : 0 : 0
Mouse : 128 : 228 : BogusEvent : 0 : 0 : 0
COMMENT : array[4] is int.Parse'd ONLY when the event resolves to Wheel - junk ignored otherwise
Mouse : 129 : 229 : Move : notanumber : 0 : 0
Mouse : 130 : 230 : Click : xyz : 0 : 0
Mouse : 131 : 231 : HorizontalWheel : 7 : 0 : 0
