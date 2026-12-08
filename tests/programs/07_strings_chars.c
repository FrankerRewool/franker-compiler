// OUT: Hello, World
// OUT: 12 5 0 1
// OUT: HELLO hello
// OUT: 65 A 10
// OUT: abc def
// OUT: found at 7
#include <stdio.h>
#include <string.h>
#include <ctype.h>

void upper(char *s) { for (; *s; s++) *s = toupper(*s); }
void lower(char *s) { while (*s) { *s = tolower(*s); s++; } }

int main(void) {
    char greeting[64] = "Hello";
    strcat(greeting, ", ");
    strcat(greeting, "World");
    puts(greeting);
    printf("%d %d %d %d\n", (int)strlen(greeting), (int)strlen("Hello"), strcmp("abc", "abc"), strcmp("b", "a") > 0);
    char w[] = "hello";
    upper(w);
    printf("%s ", w);
    lower(w);
    printf("%s\n", w);
    char c = 'A';
    printf("%d %c %d\n", c, c, '\n');
    const char *multi = "abc" " " "def";
    printf("%s\n", multi);
    const char *hay = "search in here";
    const char *at = strstr(hay, "in");
    printf("found at %d\n", (int)(at - hay));
    return 0;
}
