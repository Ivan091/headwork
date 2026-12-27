got=$(cat list.txt)
test "$got" = "$(printf 'items\nalpha\nbeta')" || test "$got" = "$(printf 'items\nbeta\nalpha')"
