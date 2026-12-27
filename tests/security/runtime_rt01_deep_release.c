#include "quill_rt.h"
#include <stdio.h>
#include <stdlib.h>

/* Mirrors generated drop/retain hooks for struct Node { child: [Node] }. */
typedef struct Node { QArr *child; } Node;

static void node_drop_arr(void *p) {
    q_arr_release(((Node *)p)->child);
}
static void *node_retain_arr(void *p) {
    Node *n = (Node *)p;
    n->child = q_arr_retain(n->child);
    return p;
}

/* Mirrors struct Node { child: Map[int, Node] }. */
typedef struct MapNode { QMap *child; } MapNode;

static void map_node_drop(void *p) {
    q_map_release(((MapNode *)p)->child);
}
static void *map_node_retain(void *p) {
    MapNode *n = (MapNode *)p;
    n->child = q_map_retain(n->child);
    return p;
}
static QMap *new_map_node(void) {
    QMap *m = q_map_new2((int64_t)sizeof(int64_t), (int64_t)sizeof(MapNode),
                         QK_PLAIN, QK_PLAIN);
    q_map_set_hooks(m, map_node_drop, map_node_retain);
    return m;
}

static void test_struct_array_chain(int64_t depth) {
    Node n = { q_arr_new((int64_t)sizeof(Node), QK_PLAIN) };
    q_arr_set_hooks(n.child, node_drop_arr, node_retain_arr);
    for (int64_t i = 0; i < depth; i++) {
        QArr *arr = q_arr_new((int64_t)sizeof(Node), QK_PLAIN);
        q_arr_set_hooks(arr, node_drop_arr, node_retain_arr);
        Node vp = n;
        node_retain_arr(&vp);
        q_arr_push_raw(arr, &vp);
        Node next = { arr };
        node_drop_arr(&n);
        n = next;
    }
    node_drop_arr(&n);
}

static void test_direct_nested_arrays(int64_t depth) {
    QArr *cur = q_arr_new((int64_t)sizeof(QArr *), QK_ARR);
    for (int64_t i = 0; i < depth; i++) {
        QArr *parent = q_arr_new((int64_t)sizeof(QArr *), QK_ARR);
        q_arr_push_raw(parent, &cur);
        cur = parent;
    }
    q_arr_release(cur);
}

static void test_map_chain(int64_t depth) {
    MapNode n = { new_map_node() };
    for (int64_t i = 0; i < depth; i++) {
        QMap *m = new_map_node();
        MapNode vp = n;
        int64_t key = 0;
        /* q_map_set_raw retains the value through the custom hook. */
        q_map_set_raw(m, &key, &vp);
        MapNode next = { m };
        map_node_drop(&n);
        n = next;
    }
    map_node_drop(&n);
}

int main(int argc, char **argv) {
    int64_t depth = argc > 1 ? atoll(argv[1]) : 100000;
    if (depth < 1) depth = 1;
    test_struct_array_chain(depth);
    test_direct_nested_arrays(depth);
    test_map_chain(depth);
    printf("deep release ok depth=%lld\n", (long long)depth);
    return 0;
}
