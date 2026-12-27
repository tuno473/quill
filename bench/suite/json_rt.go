package main
import (
	"encoding/json"
	"fmt"
)

func main() {
	doc := []byte(`{"name":"quill","version":1,"items":[1,2,3,4,5],"meta":{"ok":true,"tags":["sys","ai"]}}`)
	var total int64
	var lastLen int
	for i := 0; i < 10000; i++ {
		var m map[string]any
		if err := json.Unmarshal(doc, &m); err != nil {
			panic(err)
		}
		v := int64(m["version"].(float64))
		items := m["items"].([]any)
		total += v + int64(len(items))
		enc, err := json.Marshal(m)
		if err != nil {
			panic(err)
		}
		lastLen = len(enc)
	}
	fmt.Printf("%d %d\n", total, lastLen)
}
