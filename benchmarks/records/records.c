#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct { long long id; char name[24]; long long age; } Person;

static int by_name(const void *a, const void *b) {
    return strcmp((*(Person *const *)a)->name, (*(Person *const *)b)->name);
}

int main(void) {
    const int n = 524288;
    Person *people = malloc(n * sizeof *people);
    for (int i = 0; i < n; i++) {
        long long id = i + 1;
        people[i].id = id;
        snprintf(people[i].name, sizeof people[i].name, "person %lld", id);
        people[i].age = id * 7 - id * 3;
    }
    Person *found = NULL;
    for (int i = 0; i < n; i++)
        if (strcmp(people[i].name, "person 99999") == 0) { found = &people[i]; break; }
    if (!found) { printf("not found\n"); return 0; }
    printf("%lld\n", found->age);
    int older = 0;
    for (int i = 0; i < n; i++) older += people[i].age > 300000;
    printf("%d\n", older);
    Person **first = malloc(n * sizeof *first);
    int count = 0;
    for (int i = 0; i < n; i++) if (people[i].age >= 100) first[count++] = &people[i];
    qsort(first, count, sizeof *first, by_name);
    for (int i = 0; i < 3 && i < count; i++) printf("%s\n", first[i]->name);
    free(first);
    free(people);
    return 0;
}
