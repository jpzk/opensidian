# cb note

```base
filters:
  and:
    - file.inFolder("Fx")
formulas:
  me: this.file.name
views:
  - type: table
    name: CB1
    order:
      - file.name
      - num
      - formula.me
```

tail text
