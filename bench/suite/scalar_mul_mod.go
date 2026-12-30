package main

import "fmt"

func main() {
	s := int64(1)
	for i := int64(0); i < 20000000; i++ {
		s = (s*7 + i) % 1000000007
	}
	fmt.Printf("%d\n", s)
}
