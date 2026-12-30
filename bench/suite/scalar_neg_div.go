package main

import "fmt"

func main() {
	var s int64
	for i := int64(0); i < 30000000; i++ {
		x := 0 - i
		s += x/7 + x%7
	}
	fmt.Printf("%d\n", s)
}
