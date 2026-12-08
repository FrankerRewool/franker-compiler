// OUT: 15 5 3 2
// OUT: 1 2 3 4 5
// OUT: hello world 11
// OUT: 9 9 1
// OUT: 42 42
// OUT: 10 20 30
#include <stdio.h>
#include <string.h>

int sum(const int *p, int n) { int s = 0; for (int i = 0; i < n; i++) s += p[i]; return s; }
void swap(int *a, int *b) { int t = *a; *a = *b; *b = t; }
void fill(int arr[], int n) { for (int i = 0; i < n; i++) arr[i] = (i + 1) * 10; }

int main(void) {
    int a[5] = {1, 2, 3, 4, 5};
    int *p = a + 2;
    printf("%d %d %d %d\n", sum(a, 5), a[4], *p, (int)(p - a));
    for (int i = 0; i < 5; i++) printf("%d%c", *(a + i), i == 4 ? '\n' : ' ');
    char buf[32];
    strcpy(buf, "hello");
    strcat(buf, " world");
    printf("%s %d\n", buf, (int)strlen(buf));
    int x = 1, y = 9;
    swap(&x, &y);
    int *px = &x;
    *px = *px;
    printf("%d %d %d\n", x, *px, y);
    int m[2][3] = {{1, 2, 3}, {4, 5, 6}};
    m[1][2] = 42;
    int (*row)[3] = m;
    printf("%d %d\n", m[1][2], row[1][2]);
    int f[3];
    fill(f, 3);
    printf("%d %d %d\n", f[0], f[1], f[2]);
    return 0;
}
