package main

import "fmt"

func nextDiv(d int64) int64 {
	return (d*5+3)%97 + 2
}

func main() {
	var s int64
	d := int64(3)
	for i := int64(0); i < 20000000; i++ {
		s += i % d
		d = nextDiv(d)
	}
	fmt.Printf("%d\n", s)
}
