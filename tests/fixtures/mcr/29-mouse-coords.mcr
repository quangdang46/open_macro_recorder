COMMENT : R/C coordinate prefixes and coordinate extremes
Mouse : R10 : 20 : Move : 0 : 0 : 0
Mouse : C10 : 20 : Click : 0 : 0 : 0
Mouse : R-50 : -25 : RightClick : 0 : 0 : 0
Mouse : C-5 : C15 : MiddleButtonDown : 0 : 0 : 0
COMMENT : prefix is read from X only - Y loses its first char blindly (ys.Substring(1))
Mouse : R10 : 120 : Move : 0 : 0 : 0
Mouse : C3 : 99 : LeftButtonUp : 0 : 0 : 0
COMMENT : absolute coords, negative and i32 extremes
Mouse : -100 : -200 : Move : 0 : 0 : 0
Mouse : 2147483647 : -2147483648 : Click : 0 : 0 : 0
Mouse : -2147483648 : 2147483647 : LeftButtonUp : 0 : 0 : 0
Mouse : 1000000 : -999999 : Wheel : 3 : 0 : 0
Mouse : 10 :  20 : RightButtonDown : 0 : 0 : 0
COMMENT : truncated tail forms - useCurXY/randCoords keep the array.Length > n guards
Mouse : 640 : 480 : Click
Mouse : 1 : 2 : Move
Mouse : 3 : 4 : LeftButtonDown : 0
Mouse : 5 : 6 : RightClick : 0 : 1 : 0
Mouse : 7 : 8 : MiddleButtonUp : 0 : 0 : 4
Mouse : 9 : 10 : Click : 0 : 2 : 0
Mouse : 11 : 12 : Move : 0 : 0 : 0 : 99
