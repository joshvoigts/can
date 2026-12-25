#!/usr/bin/perl
#
# Usage: dsstore-records.pl [filter] [file ...]
# filter matches key/property prefixes; files default to ~/.Trash/.DS_Store.
# See docs/macos-trash.md for the record format.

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
