# Whole-project runs

Read only when the user names the whole project; before a release is a normal
time. Partition by directory and run the deterministic layers first.

With several agents, each file has one writer, who reads it once with every
lens. Shared files and heavy checks stay with the lead.

Coverage comes from an inventory, not a sample. Per partition, list by tool
every file and function past the size thresholds and every comment block of
four or more lines, and give each entry a verdict from reading it: changed, or
kept with the reason. Heuristics and fragmentation have no size signal, so
search each partition for the slop-table patterns. An entry without a verdict,
a verdict from a name or size alone, or a search not run leaves the partition
unfinished.

Then make one pass across partitions for what no single one shows: two
implementations of one responsibility, copies of a helper that drifted apart,
one pattern written several ways, names and idioms that disagree between
modules. An upcoming release is no reason to defer SAFE or CAREFUL items; its
blocker list is the RISKY and defect sections.
