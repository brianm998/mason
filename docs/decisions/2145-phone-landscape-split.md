# 2145: iPhone landscape split

Decision: split list/detail when width > height and width >= 800 pt (the ticket says both ~930 pt
Plus/Pro Max and ~800 pt; 800 also covers 812, 844 and 852 pt phones, where 40% is about 325+ pt,
enough for the list). List gets 40%. Below 800 the stack is kept with content width capped at 720 pt.

Alternative: split only on Pro Max (~930 pt); rejected because 800 was the stated threshold.
Selection stays in the shared `PhoneTabNav`; in the split a list tap replaces the tab's stack.

Not verified: real-device landscape and the keyboard in landscape.
