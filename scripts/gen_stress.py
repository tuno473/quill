#!/usr/bin/env python3
"""Generate progressive Quill stress tests (Mission 01, Phase 5)."""
import os
import sys


def gen_large_file(path, n_fns):
    lines = []
    for i in range(n_fns):
        lines.append(f"fn f_{i}(x: int) -> int {{")
        lines.append(f"    let a = x + {i % 97};")
        lines.append(f"    let b = a * 2 - {i % 13};")
        lines.append(f"    if b > 100 {{ return b; }}")
        lines.append(f"    return a + b;")
        lines.append("}")
    lines.append("fn main() {")
    lines.append("    var acc = 0;")
    for i in range(0, n_fns, max(1, n_fns // 50)):
        lines.append(f"    acc += f_{i}({i % 17});")
    lines.append("    println(acc);")
    lines.append("}")
    with open(path, "w") as f:
        f.write("\n".join(lines) + "\n")


def gen_deep_types(path, depth):
    lines = ["struct L0 { v: int }"]
    for i in range(1, depth):
        lines.append(f"struct L{i} {{ inner: L{i-1}, tag: int }}")
    lines.append("fn main() {")
    expr = "L0 { v: 42 }"
    for i in range(1, depth):
        expr = f"L{i} {{ inner: {expr}, tag: {i} }}"
    lines.append(f"    let x = {expr};")
    access = "x" + ".inner" * (depth - 1) + ".v"
    lines.append(f"    assert({access} == 42);")
    lines.append("    println(\"ok\");")
    lines.append("}")
    with open(path, "w") as f:
        f.write("\n".join(lines) + "\n")


def gen_deep_expr(path, depth):
    expr = "(" * depth + "1" + " + 1)" * depth
    src = f"fn main() {{\n    let x = {expr};\n    assert(x == {depth + 1});\n    println(\"ok\");\n}}\n"
    with open(path, "w") as f:
        f.write(src)


def gen_module_graph(dir_path, n_mods):
    os.makedirs(dir_path, exist_ok=True)
    for i in range(n_mods):
        lines = [f"struct T{i} {{ val: int }}"]
        if i > 0:
            lines.append(f"import m{i-1};")
            lines.append(f"fn step(x: int) -> int {{ return m{i-1}.step(x) + 1; }}")
        else:
            lines.append("fn step(x: int) -> int { return x + 1; }")
        with open(os.path.join(dir_path, f"m{i}.quill"), "w") as f:
            f.write("\n".join(lines) + "\n")
    main_lines = [
        f"import m{n_mods - 1};",
        "fn main() {",
        f"    let r = m{n_mods - 1}.step(0);",
        f"    assert(r == {n_mods});",
        "    println(\"ok\");",
        "}",
    ]
    with open(os.path.join(dir_path, "main.quill"), "w") as f:
        f.write("\n".join(main_lines) + "\n")


def gen_error_heavy(path, n_errs):
    lines = ["fn main() {"]
    for i in range(n_errs):
        lines.append(f'    let x_{i}: int = "bad_{i}";')
    lines.append("}")
    with open(path, "w") as f:
        f.write("\n".join(lines) + "\n")


def gen_recursive_tree(path):
    src = """struct Node {
    val: int,
    children: [Node],
}

fn make_tree(depth: int, seed: int) -> Node {
    if depth <= 0 {
        let empty: [Node] = [];
        return Node { val: seed, children: empty };
    }
    var kids: [Node] = [];
    kids.push(make_tree(depth - 1, seed + 1));
    kids.push(make_tree(depth - 1, seed + 2));
    return Node { val: seed, children: kids };
}

fn sum_tree(n: Node) -> int {
    var total = n.val;
    for k in n.children {
        total += sum_tree(k);
    }
    return total;
}

fn main() {
    let t = make_tree(8, 1);
    let s = sum_tree(t);
    assert(s > 0);
    println(s);
}
"""
    with open(path, "w") as f:
        f.write(src)


def gen_memory_intensive(path):
    src = """import json;

struct Key {
    a: int,
    b: str,
}

fn main() {
    var m: Map[Key, int] = Map.new();
    m.reserve(50000);
    for i in 0..50000 {
        m.set(Key { a: i, b: i.to_str() }, i);
    }
    assert(m.len() == 50000);
    assert(m[Key { a: 49999, b: "49999" }] == 49999);
    var s = "";
    for i in 0..5000 {
        s = s + "xy";
    }
    assert(s.len() == 10000);
    let j = json.parse("{\\"arr\\":[1,2,3],\\"ok\\":true,\\"name\\":\\"quill\\"}");
    assert(j.get("ok").as_bool());
    assert(j.pretty().len() > j.stringify().len());
    println("ok");
}
"""
    with open(path, "w") as f:
        f.write(src)


if __name__ == "__main__":
    out = sys.argv[1]
    os.makedirs(out, exist_ok=True)
    gen_large_file(os.path.join(out, "large_5k.quill"), 850)
    gen_large_file(os.path.join(out, "large_15k.quill"), 2500)
    gen_large_file(os.path.join(out, "large_30k.quill"), 5000)
    gen_deep_types(os.path.join(out, "deep_types_20.quill"), 20)
    gen_deep_expr(os.path.join(out, "deep_expr_50.quill"), 50)
    gen_deep_expr(os.path.join(out, "deep_expr_150.quill"), 150)
    for d in (500, 1000, 1500, 2000, 4000, 8000):
        gen_deep_expr(os.path.join(out, f"deep_expr_{d}.quill"), d)
    gen_module_graph(os.path.join(out, "mod_graph_30"), 30)
    gen_error_heavy(os.path.join(out, "errors_500.quill"), 500)
    gen_recursive_tree(os.path.join(out, "rec_tree.quill"))
    gen_memory_intensive(os.path.join(out, "mem_heavy.quill"))
