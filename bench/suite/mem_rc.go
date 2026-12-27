package main
import (
	"fmt"
	"strings"
)

func main() {
	a := make([]string, 0, 16)
	base := strings.Repeat("abcdefghij", 4)
	for i := 0; i < 3000000; i++ {
		if len(a) >= 8 {
			a = a[:len(a)-1]
		} else {
			a = append(a, base)
		}
	}
	fmt.Println(len(a))
}
