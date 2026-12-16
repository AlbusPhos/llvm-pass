define internal i32 @callee(i32 %x) {
  %s = add i32 %x, 1
  ret i32 %s
}

define i32 @flatten_caller(i32 %x) #0 {
  %r = call i32 @callee(i32 %x)
  ret i32 %r
}

attributes #0 = { flatten }
