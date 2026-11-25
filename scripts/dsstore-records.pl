#!/usr/bin/perl
#
# Print the records in a macOS .DS_Store, optionally filtered by key or
# property prefix. This is the standalone counterpart to src/dsstore.rs:
# it uses the same heuristic (scan the raw bytes for well-formed records
# rather than rebuild the B-tree), which makes it handy for checking by
# hand what Finder actually wrote.
#
#     u32 char_count | UTF-16BE key | 4-byte property | 4-byte type | payload
#
# A record is believed when its property is four printable characters,
# its type is one we know and its payload fits in the file. Anything
# else advances the scan by one byte.
#
# Usage:
#     dsstore-records.pl [filter] [file ...]
#
# filter      show only records whose key (the item's name) or property
#             (ptbL, ptbN, bwsp, ...) starts with this string
#             (default: show every record)
# file        default: ~/.Trash/.DS_Store
#
# Examples:
#     dsstore-records.pl ptb  ~/.Trash/.DS_Store   # put-back records
#     dsstore-records.pl ''   ~/.Trash/.DS_Store   # everything
#     dsstore-records.pl a.png ~/.Trash/.DS_Store  # one item's records
#
# Finder writes `ptbL` (original parent directory) and `ptbN` (original
# name) for each trashed item; both are `ustr`, so values print as text.
# A `blob` payload is binary and prints as an empty value, but its key
# and tag still show up.

use strict;
use warnings;

my $prefix = shift // '';
my @files  = @ARGV ? @ARGV : ("$ENV{HOME}/.Trash/.DS_Store");

for my $file (@files) {
  open my $fh, '<:raw', $file or die "$file: $!\n";
  local $/;
  my $d = <$fh>;
  close $fh;

  print "==> $file <==\n" if @files > 1;

  my $len = length $d;
  my $p   = 0;

  while ($p + 12 < $len) {
    my $n = unpack 'N', substr $d, $p, 4;
    if ($n < 1 || $n > 1024) { $p++; next }

    # Key, property, type and the payload's length word must all fit
    # before we can believe anything.
    my $b = $p + 12 + $n * 2;
    if ($b + 4 > $len) { $p++; next }

    my $k   = substr $d, $p + 4, $n * 2;
    my $tag = substr $d, $p + 4 + $n * 2, 4;
    my $ty  = substr $d, $p + 8 + $n * 2, 4;

    if (   $tag !~ /^[\x20-\x7e]{4}$/
        || $ty !~ /^(ustr|blob|long|shor|bool|type|comp|dutc)$/)
    {
      $p++;
      next;
    }

    my ($end, $val) = (undef, '');
    if ($ty eq 'ustr') {
      my $c = unpack 'N', substr $d, $b, 4;
      $end = $b + 4 + $c * 2;
      $val = substr $d, $b + 4, $c * 2;
    }
    elsif ($ty eq 'blob') {
      my $c = unpack 'N', substr $d, $b, 4;
      $end = $b + 4 + $c;
    }
    elsif ($ty eq 'bool') { $end = $b + 1 }
    elsif ($ty eq 'comp' || $ty eq 'dutc') { $end = $b + 8 }
    else { $end = $b + 4 }

    if ($end > $len) { $p++; next }

    (my $key = $k) =~ s/\x00//g;
    if (index($key, $prefix) == 0 || index($tag, $prefix) == 0) {
      $val =~ s/\x00//g;
      printf "at %d: key=%s tag=%s type=%s value=%s\n",
        $p, $key, $tag, $ty, $val;
    }

    $p = $end;
  }
}
