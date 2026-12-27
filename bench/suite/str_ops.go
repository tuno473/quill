package main
import (
	"fmt"
	"strings"
)

func main() {
	var b strings.Builder
	for i := 0; i < 20000; i++ {
		b.WriteString("alpha,beta,gamma;")
	}
	s := b.String()
	parts := strings.Split(s, ";")
	replaced := strings.ReplaceAll(s, "beta", "BETA")
	joined := strings.Join(parts, ":")
	fmt.Printf("%d %d %d\n", len(parts), len(replaced), len(joined))
}
