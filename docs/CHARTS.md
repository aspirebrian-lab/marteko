# Chart syntax

A chart is an element inside `show`. It reads a list of records. The `across`
field labels the horizontal axis, and each series names a field to plot.

```text
line chart of results
    across visitors
    line "Marteko" with marteko
    line ".NET" with dotnet

bar chart of results
    across visitors
    bar "Marteko" with marteko
    bar ".NET" with dotnet
```

Line charts use a numeric horizontal scale and join points in ascending order
of that value. Bar charts group series by row, in list order, and accept a
`Text` category or a number. Series values must be `Number` or `Decimal`.
Series labels are `Text` expressions. Each chart needs at least one series.

The chart follows the list and its labels. The initial page includes the plot
and a **Chart data** disclosure with the exact values in an accessible table.
The chart scales to its container and follows the page's light or dark theme.
