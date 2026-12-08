// OUT: p=(1,2) q=(3,4) d=8
// OUT: len=3 sum=6
// OUT: 24 8 4
// OUT: u.i=1065353216
// OUT: moved (10,20) copy (1,2)
#include <stdio.h>
#include <stdlib.h>

struct Point { int x, y; };
typedef struct Node { int v; struct Node *next; } Node;
struct Big { char c; double d; int i; };
union U { float f; int i; };

int manhattan(struct Point *a, struct Point *b) { return abs(a->x - b->x) + abs(a->y - b->y); }
void move(struct Point *p, int dx, int dy) { p->x += dx; p->y += dy; }

Node *push(Node *head, int v) {
    Node *n = malloc(sizeof(Node));
    n->v = v;
    n->next = head;
    return n;
}

int main(void) {
    struct Point p = {1, 2}, q = {.y = 4, .x = 3};
    printf("p=(%d,%d) q=(%d,%d) d=%d\n", p.x, p.y, q.x, q.y, manhattan(&p, &q) * 2);
    Node *list = 0;
    for (int i = 1; i <= 3; i++) list = push(list, i);
    int len = 0, sum = 0;
    for (Node *n = list; n; n = n->next) { len++; sum += n->v; }
    printf("len=%d sum=%d\n", len, sum);
    printf("%d %d %d\n", (int)sizeof(struct Big), (int)sizeof(Node *), (int)sizeof(union U));
    union U u;
    u.f = 1.0f;
    printf("u.i=%d\n", u.i);
    struct Point copy = p;
    move(&p, 9, 18);
    printf("moved (%d,%d) copy (%d,%d)\n", p.x, p.y, copy.x, copy.y);
    while (list) { Node *n = list->next; free(list); list = n; }
    return 0;
}
