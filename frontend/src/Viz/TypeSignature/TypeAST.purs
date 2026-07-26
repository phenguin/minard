-- | Simplified type AST for rendering — thin wrapper over sigil.
-- |
-- | sigil parses PureScript type syntax. Haskell signatures share most of
-- | that surface but not all of it, so `parseToRenderType` retries failed
-- | parses after normalizing Haskell-only sugar into structural PS
-- | equivalents (glyph rendering only — raw signature text shown elsewhere
-- | is untouched):
-- |   forall (es :: [Effect]) a.  ->  forall es a.
-- |   [a]                         ->  (Array a)
-- |   (a, b)                      ->  (Tuple a b)
-- |   ()                          ->  Unit
-- |   !T (strictness)             ->  T
module CE2.Viz.TypeSignature.TypeAST
  ( parseToRenderType
  , normalizeHaskellType
  , module Sigil.Parse
  , module Sigil.Types
  , module Sigil.Text
  ) where

import Prim hiding (Constraint, Row)
import Prelude

import Data.Either (hush)
import Data.Maybe (Maybe(..))
import Data.String.Regex (Regex, regex, replace, test) as Re
import Data.String.Regex.Flags (global) as Re

import Sigil.Parse (extractCtorArgs, extractCtorRenderTypes, elideAST)
import Sigil.Parse (parseToRenderType) as Sigil
import Sigil.Types (RenderType(..), RowField, Constraint)
import Sigil.Text (renderTypeToText, collectTypeVars, collectArrowParams)

-- | Parse a (PureScript or Haskell) type signature for glyph rendering.
parseToRenderType :: String -> Maybe RenderType
parseToRenderType sig = case Sigil.parseToRenderType sig of
  Just rt -> Just rt
  Nothing -> Sigil.parseToRenderType (normalizeHaskellType sig)

-- | Rewrite Haskell-only type sugar into parseable PS structure.
normalizeHaskellType :: String -> String
normalizeHaskellType = fixKindedForalls >>> fixBangs >>> fixUnit >>> fixTuples >>> fixLists
  where
  mkRe :: String -> Maybe Re.Regex
  mkRe p = hush (Re.regex p Re.global)

  applyRe :: Maybe Re.Regex -> String -> String -> String
  applyRe mre repl s = case mre of
    Just re -> Re.replace re repl s
    Nothing -> s

  -- forall (es :: [Effect]) a. — drop kind annotations on binders
  kindedBinder = mkRe """\(\s*([a-zA-Z0-9_']+)\s*::[^()]*\)(?=[^.]*\.)"""
  fixKindedForalls s =
    if hasForall s then applyRe kindedBinder "$1" s else s
  hasForall s = case mkRe "forall" of
    Just re -> Re.test re s
    Nothing -> false

  -- !T strictness annotations
  bang = mkRe """!(?=[A-Z(\[])"""
  fixBangs = applyRe bang ""

  -- () unit
  unitRe = mkRe """\(\)"""
  fixUnit = applyRe unitRe "Unit"

  -- (a, b) pairs (applied twice so one shallow nesting level resolves)
  tuple = mkRe """\(([^(),]+),\s*([^(),]+)\)"""
  fixTuples s = applyRe tuple "(Tuple $1 $2)" (applyRe tuple "(Tuple $1 $2)" s)

  -- [a] list types (two passes handle [[a]]); leave promoted/type-level
  -- lists ('[...]) alone
  list = mkRe """(^|[^'])\[([^\[\]]+)\]"""
  fixLists s = applyRe list "$1(Array $2)" (applyRe list "$1(Array $2)" s)
