// Go port of the JSON processor benchmark application.
package main

import (
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"math"
	"os"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
)

func fail(code int, msg string) {
	fmt.Fprintln(os.Stderr, "error:", msg)
	os.Exit(code)
}

func isTrimSpace(c byte) bool {
	return c == ' ' || c == '\t' || c == '\n' || c == '\r'
}

func transform(s string, upper bool) string {
	a, b := 0, len(s)
	for a < b && isTrimSpace(s[a]) {
		a++
	}
	for b > a && isTrimSpace(s[b-1]) {
		b--
	}
	out := []byte(s[a:b])
	for i, c := range out {
		if upper {
			if c >= 'a' && c <= 'z' {
				out[i] = c - 'a' + 'A'
			}
		} else if c >= 'A' && c <= 'Z' {
			out[i] = c - 'A' + 'a'
		}
	}
	return string(out)
}

func asInt64(v any) (int64, bool) {
	n, ok := v.(json.Number)
	if !ok {
		return 0, false
	}
	x, err := strconv.ParseInt(string(n), 10, 64)
	if err != nil {
		return 0, false
	}
	return x, true
}

func addOverflows(a, b int64) bool {
	if b > 0 {
		return a > math.MaxInt64-b
	}
	if b < 0 {
		return a < math.MinInt64-b
	}
	return false
}

func writeAtomic(path string, data []byte) error {
	dir := filepath.Dir(path)
	f, err := os.CreateTemp(dir, ".processor-*")
	if err != nil {
		return err
	}
	tmp := f.Name()
	if _, err := f.Write(data); err != nil {
		f.Close()
		os.Remove(tmp)
		return err
	}
	if err := f.Close(); err != nil {
		os.Remove(tmp)
		return err
	}
	mode := os.FileMode(0o644)
	if st, err := os.Stat(path); err == nil {
		mode = st.Mode().Perm()
	}
	if err := os.Chmod(tmp, mode); err != nil {
		os.Remove(tmp)
		return err
	}
	if err := os.Rename(tmp, path); err != nil {
		os.Remove(tmp)
		return err
	}
	return nil
}

func main() {
	if len(os.Args) < 3 || len(os.Args) > 4 {
		fail(1, "usage: processor <input.json> <output.json> [min_score]")
	}
	inPath, outPath := os.Args[1], os.Args[2]
	minScore := int64(50)
	if len(os.Args) == 4 {
		x, err := strconv.ParseInt(os.Args[3], 10, 64)
		if err != nil {
			fail(1, "invalid min_score")
		}
		minScore = x
	}
	raw, err := os.ReadFile(inPath)
	if err != nil {
		fail(2, "cannot read input file")
	}
	dec := json.NewDecoder(bytes.NewReader(raw))
	dec.UseNumber()
	var root any
	if err := dec.Decode(&root); err != nil {
		fail(3, "invalid json")
	}
	var extra any
	if err := dec.Decode(&extra); err != io.EOF {
		fail(3, "invalid json")
	}
	recs, ok := root.([]any)
	if !ok {
		fail(3, "schema error: root must be an array")
	}
	items := make([]map[string]any, 0, len(recs))
	groups := make(map[string]map[string]int64)
	kept := int64(0)
	sumScore := int64(0)
	for _, rv := range recs {
		rec, ok := rv.(map[string]any)
		if !ok {
			fail(3, "schema error: invalid record")
		}
		id, okID := asInt64(rec["id"])
		name, okName := rec["name"].(string)
		group, okGroup := rec["group"].(string)
		score, okScore := asInt64(rec["score"])
		tags, okTags := rec["tags"].([]any)
		if !okID || !okName || !okGroup || !okScore || !okTags {
			fail(3, "schema error: invalid record")
		}
		for _, tv := range tags {
			if _, ok := tv.(string); !ok {
				fail(3, "schema error: invalid record")
			}
		}
		if score < minScore {
			continue
		}
		name = transform(name, false)
		group = transform(group, true)
		if strings.IndexByte(group, 0) >= 0 {
			fail(3, "schema error: group contains NUL")
		}
		if score > 4611686018427387903 || score < -4611686018427387904 {
			fail(3, "integer overflow while doubling scores")
		}
		doubled := score * 2
		if addOverflows(sumScore, doubled) {
			fail(3, "integer overflow while doubling scores")
		}
		outTags := make([]string, 0, len(tags))
		for _, tv := range tags {
			outTags = append(outTags, transform(tv.(string), false))
		}
		items = append(items, map[string]any{
			"id":        id,
			"name":      name,
			"group":     group,
			"score":     doubled,
			"tags":      outTags,
			"tag_count": len(tags),
		})
		g, ok := groups[group]
		if ok {
			if g["count"] == math.MaxInt64 || addOverflows(g["sum_score"], doubled) {
				fail(3, "integer overflow in group aggregate")
			}
			g["count"]++
			g["sum_score"] += doubled
			if doubled > g["max_score"] {
				g["max_score"] = doubled
			}
		} else {
			groups[group] = map[string]int64{"count": 1, "sum_score": doubled, "max_score": doubled}
		}
		kept++
		sumScore += doubled
	}
	keys := make([]string, 0, len(groups))
	for k := range groups {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	out := map[string]any{
		"total":     len(recs),
		"kept":      kept,
		"sum_score": sumScore,
		"groups":    groups,
		"items":     items,
	}
	var b bytes.Buffer
	enc := json.NewEncoder(&b)
	enc.SetEscapeHTML(false)
	if err := enc.Encode(out); err != nil {
		fail(2, "cannot serialize output")
	}
	blob := bytes.TrimSuffix(b.Bytes(), []byte("\n"))
	if err := writeAtomic(outPath, blob); err != nil {
		fail(2, "cannot write output file")
	}
	fmt.Printf("total=%d kept=%d sum=%d\n", len(recs), kept, sumScore)
}
