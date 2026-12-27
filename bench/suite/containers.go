package main
import "fmt"

type P struct{ x, y int64 }

func main() {
	arr := make([]int64, 0, 32)
	m := make(map[int64]int64, 1024)
	s := ""
	var acc int64
	p := P{1, 2}
	for i := int64(0); i < 2000000; i++ {
		arr = append(arr, i)
		if len(arr) > 16 {
			acc += arr[len(arr)-1]
			arr = arr[:len(arr)-1]
		}
		m[i%1000] = i
		if v, ok := m[i%1000]; ok {
			acc += v
		}
		if i%10 == 0 {
			s += "x"
			if len(s) > 64 {
				s = ""
			}
		}
		p.x++
		acc += i % 3
	}
	fmt.Printf("%d %d %d %d %d\n", acc, len(s), len(arr), len(m), p.x)
}
