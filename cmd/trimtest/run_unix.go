//go:build unix

package main

import (
	"os"
	"syscall"
)

// run replaces this process with the binary, so signals and the exit status are the binary's own. It returns only if
// that fails.
func run(binary string, args []string) error {
	return syscall.Exec(binary, append([]string{binary}, args...), os.Environ())
}
