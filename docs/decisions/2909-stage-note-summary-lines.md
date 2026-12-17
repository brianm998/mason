# 2909: add Summary lines rather than extend the exempt list

Summary: the ten notes that broke lint get Summary lines; the exempt list stays as it is because it may only shrink.

The base was red because ten stage notes had no `Summary: ` line. Adding the exemption would grow a list
that is meant to shrink, so each note gets a one-line summary taken from its own text.
