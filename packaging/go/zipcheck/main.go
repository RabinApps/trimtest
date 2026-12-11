// Command zipcheck fails when a directory cannot be published as a Go module: `go install` fetches the whole
// repository as a zip, which rejects some file names (and names differing only in case) anywhere in it.
//
//	go run . ../../..
package main

import (
	"fmt"
	"os"

	"golang.org/x/mod/zip"
)

func main() {
	if len(os.Args) != 2 {
		fmt.Fprintln(os.Stderr, "usage: zipcheck <module directory>")
		os.Exit(2)
	}
	files, err := zip.CheckDir(os.Args[1])
	if err != nil {
		fmt.Fprintln(os.Stderr, "zipcheck:", err)
		os.Exit(1)
	}
	fmt.Printf("%d files can be zipped as a module\n", len(files.Valid))
}
