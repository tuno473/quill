package main
import "fmt"

func fib(n int64) int64 {
	if n < 2 {
		return n
	}
	return fib(n-1) + fib(n-2)
}

func main() {
	var s int64
	for i := int64(0); i < 200000000; i++ {
		s += i % 7
	}
	f := fib(34)
	fmt.Printf("%d %d\n", s, f)
}
