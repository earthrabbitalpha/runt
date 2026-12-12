// SPDX-License-Identifier: GPL-3.0-or-later

package patches

import (
	"strings"
	"testing"
)

func TestRosemarySeriesEmbedsChkstkAlias(t *testing.T) {
	const patchName = "rosemary-chkstk-import-alias.patch"
	series, err := Series()
	if err != nil {
		t.Fatal(err)
	}
	found := false
	for _, name := range series {
		if name == patchName {
			found = true
			break
		}
	}
	if !found {
		t.Fatalf("%s is not in the embedded Rosemary series", patchName)
	}

	patch, err := Read(patchName)
	if err != nil {
		t.Fatalf("read embedded %s: %v", patchName, err)
	}
	for _, symbol := range []string{
		`"___chkstk_darwin" => chkstk`,
		`sig!("____chkstk_darwin", V)`,
		`"____chkstk_darwin" => Some(bind!`,
	} {
		if !strings.Contains(string(patch), symbol) {
			t.Errorf("%s does not contain %q", patchName, symbol)
		}
	}
}
