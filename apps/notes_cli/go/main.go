// Go port of the notes CLI benchmark application.
package main

import (
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
)

type Task struct {
	ID       int64  `json:"id"`
	Title    string `json:"title"`
	Priority int64  `json:"priority"`
	Done     bool   `json:"done"`
	Tag      string `json:"tag"`
}

type Config struct {
	File            string
	DefaultPriority int64
	MaxTitle        int64
}

type Loaded struct {
	ByID map[int64]Task
	IDs  []int64
}

func fail(code int, msg string) {
	fmt.Fprintln(os.Stderr, "error:", msg)
	os.Exit(code)
}

func parseI64(s string) (int64, bool) {
	if s == "" {
		return 0, false
	}
	x, err := strconv.ParseInt(s, 10, 64)
	if err != nil {
		return 0, false
	}
	return x, true
}

func decodeJSON(raw []byte) (any, bool) {
	dec := json.NewDecoder(bytes.NewReader(raw))
	dec.UseNumber()
	var root any
	if err := dec.Decode(&root); err != nil {
		return nil, false
	}
	var extra any
	if err := dec.Decode(&extra); err != io.EOF {
		return nil, false
	}
	return root, true
}

func jsonInt(v any) (int64, bool) {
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

func loadConfig(hasExplicit bool, explicit string) Config {
	cfg := Config{File: "tasks.json", DefaultPriority: 2, MaxTitle: 80}
	path := "tasks.config.json"
	required := false
	if hasExplicit {
		path = explicit
		required = true
	} else if env := os.Getenv("TASKS_CONFIG"); env != "" {
		path = env
		required = true
	}

	st, err := os.Stat(path)
	if err != nil {
		if os.IsNotExist(err) {
			if required {
				fail(3, "config file '"+path+"' not found")
			}
			return cfg
		}
		fail(3, "cannot read config file '"+path+"'")
	}
	if st.IsDir() {
		fail(3, "cannot read config file '"+path+"'")
	}
	raw, err := os.ReadFile(path)
	if err != nil {
		fail(3, "cannot read config file '"+path+"'")
	}
	parsed, ok := decodeJSON(raw)
	if !ok {
		fail(3, "invalid config '"+path+"'")
	}
	root, ok := parsed.(map[string]any)
	if !ok {
		fail(3, "invalid config '"+path+"': expected an object")
	}
	if v, has := root["file"]; has {
		s, ok := v.(string)
		if !ok {
			fail(3, "invalid config: 'file' must be a string")
		}
		if s == "" {
			fail(3, "invalid config: 'file' must be a non-empty path")
		}
		cfg.File = s
	}
	if v, has := root["default_priority"]; has {
		p, ok := jsonInt(v)
		if !ok {
			fail(3, "invalid config: 'default_priority' must be an integer")
		}
		if p < 1 || p > 5 {
			fail(3, "invalid config: 'default_priority' must be between 1 and 5")
		}
		cfg.DefaultPriority = p
	}
	if v, has := root["max_title"]; has {
		m, ok := jsonInt(v)
		if !ok {
			fail(3, "invalid config: 'max_title' must be an integer")
		}
		if m < 1 || m > 500 {
			fail(3, "invalid config: 'max_title' must be between 1 and 500")
		}
		cfg.MaxTitle = m
	}
	return cfg
}

func loadTasks(path string, mustExist bool) Loaded {
	byID := make(map[int64]Task)
	ids := []int64{}
	st, err := os.Stat(path)
	if err != nil {
		if os.IsNotExist(err) {
			if mustExist {
				fail(2, "data file '"+path+"' not found")
			}
			return Loaded{ByID: byID, IDs: ids}
		}
		fail(2, "cannot read data file '"+path+"'")
	}
	if st.IsDir() {
		fail(2, "cannot read data file '"+path+"'")
	}
	raw, err := os.ReadFile(path)
	if err != nil {
		fail(2, "cannot read data file '"+path+"'")
	}
	parsed, ok := decodeJSON(raw)
	if !ok {
		fail(3, "invalid data '"+path+"'")
	}
	arr, ok := parsed.([]any)
	if !ok {
		fail(3, "invalid data '"+path+"': expected a JSON array")
	}
	for i, el := range arr {
		where := "invalid data '" + path + "': task " + strconv.Itoa(i)
		obj, ok := el.(map[string]any)
		if !ok {
			fail(3, where+" is not an object")
		}
		vID, hasID := obj["id"]
		vTitle, hasTitle := obj["title"]
		vPriority, hasPriority := obj["priority"]
		vDone, hasDone := obj["done"]
		vTag, hasTag := obj["tag"]
		if !hasID || !hasTitle || !hasPriority || !hasDone || !hasTag {
			fail(3, where+" is missing a field")
		}
		id, okID := jsonInt(vID)
		title, okTitle := vTitle.(string)
		priority, okPriority := jsonInt(vPriority)
		done, okDone := vDone.(bool)
		tag, okTag := vTag.(string)
		if !okID || !okTitle || !okPriority || !okDone || !okTag {
			fail(3, where+" has a field with the wrong type")
		}
		if id < 1 {
			fail(3, where+": 'id' must be an integer >= 1")
		}
		if _, dup := byID[id]; dup {
			fail(3, "invalid data '"+path+"': duplicate task id "+strconv.FormatInt(id, 10))
		}
		if title == "" {
			fail(3, where+": 'title' must be a non-empty string")
		}
		if priority < 1 || priority > 5 {
			fail(3, where+": 'priority' must be between 1 and 5")
		}
		byID[id] = Task{ID: id, Title: title, Priority: priority, Done: done, Tag: tag}
		ids = append(ids, id)
	}
	sort.Slice(ids, func(i, j int) bool { return ids[i] < ids[j] })
	return Loaded{ByID: byID, IDs: ids}
}

func encodeCompact(v any) []byte {
	var b bytes.Buffer
	enc := json.NewEncoder(&b)
	enc.SetEscapeHTML(false)
	if err := enc.Encode(v); err != nil {
		fail(2, "cannot serialize data")
	}
	return bytes.TrimSuffix(b.Bytes(), []byte("\n"))
}

func encodePretty(v any) []byte {
	var b bytes.Buffer
	enc := json.NewEncoder(&b)
	enc.SetEscapeHTML(false)
	enc.SetIndent("", "  ")
	if err := enc.Encode(v); err != nil {
		fail(2, "cannot serialize data")
	}
	return bytes.TrimSuffix(b.Bytes(), []byte("\n"))
}

func writeAtomic(path string, data []byte) error {
	dir := filepath.Dir(path)
	f, err := os.CreateTemp(dir, ".tasks-*")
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

func tasksInOrder(loaded Loaded, pendingOnly bool) []Task {
	out := make([]Task, 0, len(loaded.IDs))
	for _, id := range loaded.IDs {
		t := loaded.ByID[id]
		if pendingOnly && t.Done {
			continue
		}
		out = append(out, t)
	}
	return out
}

func saveTasks(path string, loaded Loaded) {
	if err := writeAtomic(path, encodeCompact(tasksInOrder(loaded, false))); err != nil {
		fail(2, "cannot write data file '"+path+"'")
	}
}

func cmdAdd(rest []string, cfg Config, dataPath string) {
	title := ""
	hasTitle := false
	priority := cfg.DefaultPriority
	tag := ""
	for j := 0; j < len(rest); {
		a := rest[j]
		if a == "--priority" {
			if j+1 >= len(rest) {
				fail(1, "missing value for --priority")
			}
			p, ok := parseI64(rest[j+1])
			if !ok || p < 1 || p > 5 {
				fail(1, "invalid priority '"+rest[j+1]+"'")
			}
			priority = p
			j += 2
		} else if a == "--tag" {
			if j+1 >= len(rest) {
				fail(1, "missing value for --tag")
			}
			tag = rest[j+1]
			j += 2
		} else if strings.HasPrefix(a, "--") {
			fail(1, "unknown option '"+a+"' for 'add'")
		} else {
			if hasTitle {
				fail(1, "unexpected extra argument for 'add'")
			}
			title = a
			hasTitle = true
			j++
		}
	}
	if !hasTitle {
		fail(1, "missing title for 'add'")
	}
	if title == "" {
		fail(1, "title must not be empty")
	}
	if int64(len(title)) > cfg.MaxTitle {
		fail(1, "title too long (max "+strconv.FormatInt(cfg.MaxTitle, 10)+" bytes)")
	}
	loaded := loadTasks(dataPath, false)
	nextID := int64(1)
	if len(loaded.IDs) > 0 {
		last := loaded.IDs[len(loaded.IDs)-1]
		if last == 9223372036854775807 {
			fail(1, "task id overflow")
		}
		nextID = last + 1
	}
	loaded.ByID[nextID] = Task{ID: nextID, Title: title, Priority: priority, Done: false, Tag: tag}
	loaded.IDs = append(loaded.IDs, nextID)
	saveTasks(dataPath, loaded)
	fmt.Printf("added %d\n", nextID)
}

func cmdList(rest []string, dataPath string) {
	pendingOnly := false
	asJSON := false
	for _, a := range rest {
		if a == "--pending" {
			pendingOnly = true
		} else if a == "--json" {
			asJSON = true
		} else {
			fail(1, "unknown argument '"+a+"' for 'list'")
		}
	}
	loaded := loadTasks(dataPath, false)
	if asJSON {
		fmt.Println(string(encodeCompact(tasksInOrder(loaded, pendingOnly))))
		return
	}
	for _, t := range tasksInOrder(loaded, pendingOnly) {
		mark := " "
		if t.Done {
			mark = "x"
		}
		tag := t.Tag
		if tag == "" {
			tag = "-"
		}
		fmt.Printf("#%d [%s] p%d %s %s\n", t.ID, mark, t.Priority, tag, t.Title)
	}
}

func parseTaskID(raw, command string) int64 {
	id, ok := parseI64(raw)
	if !ok || id <= 0 {
		fail(1, "invalid task id '"+raw+"' for '"+command+"'")
	}
	return id
}

func cmdDone(rest []string, dataPath string) {
	if len(rest) != 1 {
		fail(1, "usage: done <id>")
	}
	id := parseTaskID(rest[0], "done")
	loaded := loadTasks(dataPath, false)
	t, ok := loaded.ByID[id]
	if !ok {
		fail(4, "task "+strconv.FormatInt(id, 10)+" not found")
	}
	if t.Done {
		fmt.Printf("already done %d\n", id)
		return
	}
	t.Done = true
	loaded.ByID[id] = t
	saveTasks(dataPath, loaded)
	fmt.Printf("done %d\n", id)
}

func cmdRemove(rest []string, dataPath string) {
	if len(rest) != 1 {
		fail(1, "usage: remove <id>")
	}
	id := parseTaskID(rest[0], "remove")
	loaded := loadTasks(dataPath, false)
	if _, ok := loaded.ByID[id]; !ok {
		fail(4, "task "+strconv.FormatInt(id, 10)+" not found")
	}
	pos := sort.Search(len(loaded.IDs), func(i int) bool { return loaded.IDs[i] >= id })
	loaded.IDs = append(loaded.IDs[:pos], loaded.IDs[pos+1:]...)
	delete(loaded.ByID, id)
	saveTasks(dataPath, loaded)
	fmt.Printf("removed %d\n", id)
}

func cmdStats(rest []string, dataPath string) {
	if len(rest) != 0 {
		fail(1, "usage: stats")
	}
	loaded := loadTasks(dataPath, false)
	var total, done, p1, p2, p3, p4, p5 int64
	for _, id := range loaded.IDs {
		t := loaded.ByID[id]
		total++
		if t.Done {
			done++
		}
		switch t.Priority {
		case 1:
			p1++
		case 2:
			p2++
		case 3:
			p3++
		case 4:
			p4++
		case 5:
			p5++
		}
	}
	fmt.Printf("total=%d pending=%d done=%d p1=%d p2=%d p3=%d p4=%d p5=%d\n",
		total, total-done, done, p1, p2, p3, p4, p5)
}

func cmdValidate(rest []string, dataPath string) {
	if len(rest) != 0 {
		fail(1, "usage: validate")
	}
	loadTasks(dataPath, true)
	fmt.Println("ok")
}

func cmdExport(rest []string, dataPath string) {
	if len(rest) != 1 {
		fail(1, "usage: export <path>")
	}
	outPath := rest[0]
	loaded := loadTasks(dataPath, true)
	if err := writeAtomic(outPath, encodePretty(tasksInOrder(loaded, false))); err != nil {
		fail(2, "cannot write export file '"+outPath+"'")
	}
	fmt.Printf("exported %s\n", outPath)
}

func main() {
	args := os.Args
	fileOpt := ""
	hasFile := false
	configOpt := ""
	hasConfig := false
	i := 1
	for i < len(args) {
		a := args[i]
		if a == "--file" {
			if i+1 >= len(args) {
				fail(1, "missing value for --file")
			}
			fileOpt = args[i+1]
			hasFile = true
			i += 2
		} else if a == "--config" {
			if i+1 >= len(args) {
				fail(1, "missing value for --config")
			}
			configOpt = args[i+1]
			hasConfig = true
			i += 2
		} else if strings.HasPrefix(a, "--") && len(a) > 2 {
			fail(1, "unknown global option '"+a+"'")
		} else {
			break
		}
	}
	if i >= len(args) {
		fmt.Fprintln(os.Stderr, "error: missing command")
		fmt.Fprintln(os.Stderr, "usage: tasks [--file PATH] [--config PATH] <command> [args]")
		os.Exit(1)
	}
	command := args[i]
	rest := args[i+1:]
	cfg := loadConfig(hasConfig, configOpt)
	dataPath := cfg.File
	if hasFile {
		dataPath = fileOpt
	}
	switch command {
	case "add":
		cmdAdd(rest, cfg, dataPath)
	case "list":
		cmdList(rest, dataPath)
	case "done":
		cmdDone(rest, dataPath)
	case "remove":
		cmdRemove(rest, dataPath)
	case "stats":
		cmdStats(rest, dataPath)
	case "validate":
		cmdValidate(rest, dataPath)
	case "export":
		cmdExport(rest, dataPath)
	default:
		fail(1, "unknown command '"+command+"'")
	}
}
